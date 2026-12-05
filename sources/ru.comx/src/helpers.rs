use aidoku::{
	Chapter, ContentRating, Manga, MangaPageResult, MangaStatus, Result, Viewer,
	alloc::{String, Vec, string::ToString, vec},
	imports::{
		defaults::{defaults_get, defaults_get_map},
		html::{Document, Html},
		net::{Request, Response},
	},
	prelude::*,
};

use crate::guard::{self, Guard};
use crate::models::{ChapterList, PageList};
use crate::{BASE_URL, GUARD_COOKIE, IMAGE_HOST_KEY, LOGIN_KEY, REFERER};

/// Seconds a site request may wait for data before failing.
pub const REQUEST_TIMEOUT: f64 = 8.0;

/// Shown whenever the site guard or the login wall blocks a request.
pub const LOGIN_REQUIRED: &str =
	"Com-X: требуется проверка браузера. Откройте Настройки источника → Войти через сайт";
const NOT_FOUND: &str = "Com-X: страница не найдена или доступна только с аккаунтом (Настройки источника → Войти через сайт)";
pub const ACCOUNT_REQUIRED: &str = "Com-X: тайтл доступен только с аккаунтом. Откройте Настройки источника → Войти через сайт и войдите в аккаунт";
const CHAPTER_UNAVAILABLE: &str =
	"Com-X: глава недоступна. Откройте Настройки источника → Войти через сайт и войдите в аккаунт";
const CHAPTER_REMOVED: &str = "Com-X: глава удалена по требованию правообладателя";

/// Cookies for site requests: those captured by the web login, with the
/// guard cookie from a background WebView pass taking precedence.
///
/// The guard cookie is bound to the User-Agent (and IP) it was obtained with.
/// For a WebView pass that User-Agent is returned to be sent explicitly; for
/// the manual login none is set, so Aidoku sends its default WebView UA.
fn cookie_header() -> (Option<String>, Option<String>) {
	let mut cookies = defaults_get_map(LOGIN_KEY).unwrap_or_default();
	let mut user_agent = None;
	if let Some((guard_cookie, guard_ua)) = guard::stored() {
		cookies.insert(GUARD_COOKIE.into(), guard_cookie);
		user_agent = guard_ua;
	}
	if cookies.is_empty() {
		return (None, user_agent);
	}
	let mut header = String::new();
	for (name, value) in cookies.iter() {
		if !header.is_empty() {
			header.push_str("; ");
		}
		header.push_str(name);
		header.push('=');
		header.push_str(value);
	}
	(Some(header), user_agent)
}

/// Adds site headers (Referer, stored cookies, matching User-Agent) to a request.
pub fn site_request(request: Request) -> Request {
	let mut request = request.header("Referer", REFERER).timeout(REQUEST_TIMEOUT);
	let (cookie, user_agent) = cookie_header();
	if let Some(cookie) = cookie {
		request = request.header("Cookie", &cookie);
	}
	if let Some(user_agent) = user_agent {
		request = request.header("User-Agent", &user_agent);
	}
	request
}

/// Whether a response is the anti-bot challenge (`/_c?t=...`) instead of content.
fn is_guard(response: &Response) -> bool {
	response
		.get_url()
		.and_then(|url| {
			url.strip_prefix(BASE_URL)
				.map(|path| path.starts_with("/_c?") || path.starts_with("/_c/"))
		})
		.unwrap_or(false)
}

enum Fetched {
	Page(Document, Option<String>),
	Guard,
}

fn fetch_once(request: Request) -> Result<Fetched> {
	let request = site_request(request);
	let url = request.url().cloned().unwrap_or_default();
	println!("[comx] -> {url}");
	let response = request.send().inspect_err(|e| {
		println!("[comx] <- {url}: {e:?}");
	})?;
	let status = response.status_code();
	println!("[comx] <- {url}: HTTP {status}");
	let body = response.get_string()?;
	// The guard redirects GET requests to `/_c?t=…`, which serves the check
	// page (`pow_nonce`) with 404. Without a browser-like client it may also be
	// a bare 3xx/4xx.
	let markers = [
		("final URL /_c", is_guard(&response)),
		("pow_nonce", body.contains("pow_nonce")),
		("/_c?t= link", body.contains("/_c?t=")),
	];
	let found: Vec<&str> = markers.iter().filter(|m| m.1).map(|m| m.0).collect();
	if !found.is_empty() {
		println!("[comx]    check page: {}", found.join(", "));
		return Ok(Fetched::Guard);
	}
	if (300..500).contains(&status) {
		// a real DLE page: "публикаций не найдено, либо у Вас нет доступа"
		if body.contains("dle-content") || body.contains("message-info") {
			println!("[comx]    site page with HTTP {status}: not found / no access");
			bail!("{NOT_FOUND}");
		}
		let start: String = body.chars().take(120).collect();
		println!(
			"[comx]    unrecognized HTTP {status} ({} bytes, final URL {}): {start:?}",
			body.len(),
			response.get_url().unwrap_or_default()
		);
		return Ok(Fetched::Guard);
	}
	if status >= 500 {
		bail!("Com-X: сайт недоступен (HTTP {status}), попробуйте позже");
	}
	let final_url = response.get_url();
	let html = Html::parse_with_url(body, final_url.as_deref().unwrap_or(REFERER))?;
	Ok(Fetched::Page(html, final_url))
}

/// Sends a site request and returns its HTML. On the guard page the check is
/// passed once in a background WebView and the request is repeated once;
/// if that doesn't help, the user is sent to the manual web login.
pub fn fetch_html(
	guard: &Guard,
	make_request: impl Fn() -> Result<Request>,
) -> Result<(Document, Option<String>)> {
	if let Fetched::Page(html, url) = fetch_once(make_request()?)? {
		return Ok((html, url));
	}
	let (_, user_agent) = cookie_header();
	println!(
		"[comx] guard: request blocked, request UA {}",
		guard::describe_user_agent(user_agent.as_deref())
	);
	if !guard.solve() {
		bail!("{LOGIN_REQUIRED}");
	}
	let (_, user_agent) = cookie_header();
	match fetch_once(make_request()?)? {
		Fetched::Page(html, url) => {
			println!(
				"[comx] guard: retry passed, request UA {}",
				guard::describe_user_agent(user_agent.as_deref())
			);
			Ok((html, url))
		}
		Fetched::Guard => {
			println!(
				"[comx] guard: retry still blocked with the WebView cookie, request UA {}",
				guard::describe_user_agent(user_agent.as_deref())
			);
			bail!("{LOGIN_REQUIRED}")
		}
	}
}

pub fn get_html(guard: &Guard, url: &str) -> Result<Document> {
	fetch_html(guard, || Ok(Request::get(url)?)).map(|(html, _)| html)
}

/// POSTs a DLE sort form (the catalog keeps its order in the session otherwise).
pub fn post_sorted(
	guard: &Guard,
	url: &str,
	sort: &str,
	direction: &str,
	scope: &str,
) -> Result<Document> {
	let body = format!(
		"dlenewssortby={sort}&dledirection={direction}&set_new_sort=dle_sort_{scope}&set_direction_sort=dle_direction_{scope}"
	);
	fetch_html(guard, || {
		Ok(Request::post(url)?
			.header("Content-Type", "application/x-www-form-urlencoded")
			.body(body.as_bytes()))
	})
	.map(|(html, _)| html)
}

/// Strips the site origin from an absolute url, leaving `/123-slug.html`.
pub fn to_key(url: &str) -> Option<String> {
	let path = [
		"https://com-x.life",
		"https://ru.com-x.life",
		"https://www.com-x.life",
	]
	.iter()
	.find_map(|host| url.strip_prefix(host))
	.unwrap_or(url);
	path.starts_with('/').then(|| path.to_string())
}

/// "Original / Russian" → "Russian".
pub fn local_title(title: &str) -> String {
	title
		.rsplit(" / ")
		.next()
		.unwrap_or(title)
		.trim()
		.to_string()
}

/// Whether to use rus.com-x.life for images: forced in settings, or picked by
/// the site itself (`cx_imghost` cookie from the web login or a WebView pass).
fn use_ru_images() -> bool {
	if defaults_get::<bool>(IMAGE_HOST_KEY).unwrap_or(false) {
		return true;
	}
	defaults_get_map(LOGIN_KEY)
		.and_then(|cookies| cookies.get(guard::IMAGE_HOST_COOKIE).cloned())
		.or_else(guard::stored_image_host)
		.is_some_and(|host| host.trim() == "rus")
}

/// Uploads are mirrored on img.com-x.life (global) and rus.com-x.life (Russia,
/// often unreachable elsewhere); point them at the host chosen in settings.
pub fn fix_image_host(url: String) -> String {
	const GLOBAL: &str = "://img.com-x.life/";
	const RUSSIA: &str = "://rus.com-x.life/";
	if use_ru_images() {
		url.replacen(GLOBAL, RUSSIA, 1)
	} else {
		url.replacen(RUSSIA, GLOBAL, 1)
	}
}

fn image_attr(element: &aidoku::imports::html::Element) -> Option<String> {
	element
		.attr("abs:data-src")
		.filter(|src| !src.is_empty())
		.or_else(|| element.attr("abs:src"))
		.filter(|src| !src.is_empty())
		.map(fix_image_host)
}

/// Parses a catalog or search result page.
pub fn parse_manga_list(html: &Document) -> Result<MangaPageResult> {
	if html.select_first("#dle-content").is_none() {
		bail!("{LOGIN_REQUIRED}");
	}
	let entries = html
		.select("#dle-content > .readed")
		.map(|elements| {
			elements
				.filter_map(|element| {
					let link = element.select_first(".readed__title > a")?;
					let url = link.attr("abs:href")?;
					let title = local_title(&link.own_text().or_else(|| link.text())?);
					Some(Manga {
						key: to_key(&url)?,
						title,
						cover: element.select_first("img").and_then(|img| image_attr(&img)),
						url: Some(url),
						..Default::default()
					})
				})
				.collect::<Vec<_>>()
		})
		.unwrap_or_default();

	let has_next_page = html
		.select_first("div.pagination__pages")
		.and_then(|el| el.children().next_back())
		.and_then(|child| child.tag_name())
		.is_some_and(|tag| tag == "a");

	Ok(MangaPageResult {
		entries,
		has_next_page,
	})
}

/// Value of a `.page__list` row such as "Автор: …".
/// Rows look like `<li><div>Статус:</div>Завершён</li>` (the value may be a link).
fn info_row(html: &Document, label: &str) -> Option<String> {
	html.select(".page__list > li")?.find_map(|row| {
		let name = row.select_first("div")?.text()?;
		if !name.trim().starts_with(label) {
			return None;
		}
		let text = row.text()?;
		let value = text
			.trim()
			.strip_prefix(name.trim())
			.unwrap_or(&text)
			.trim();
		(!value.is_empty()).then(|| value.to_string())
	})
}

fn parse_status(status: Option<&str>) -> MangaStatus {
	let Some(status) = status.map(|s| s.to_lowercase()) else {
		return MangaStatus::Unknown;
	};
	if status.contains("перевод продолжается") {
		// the original is finished, only the translation is ongoing
		MangaStatus::Completed
	} else if status.contains("продолжается")
		|| status.contains(" из ")
		|| status.contains("онгоинг")
	{
		MangaStatus::Ongoing
	} else if ["заверш", "лимитка", "ван шот", "графический роман"]
		.iter()
		.any(|s| status.contains(s))
	{
		MangaStatus::Completed
	} else if status.contains("заморож") || status.contains("приостановлен") {
		MangaStatus::Hiatus
	} else {
		MangaStatus::Unknown
	}
}

/// Section from the breadcrumbs: Манга / Манхва / Маньхуа / Комиксы.
fn category(html: &Document) -> Option<String> {
	html.select(".speedbar a")
		.and_then(|mut links| links.next_back())
		.and_then(|link| link.text())
}

pub fn parse_details(html: &Document, manga: &mut Manga) {
	if let Some(title) = html
		.select_first("header.page__header h1")
		.and_then(|el| el.text())
	{
		manga.title = local_title(&title);
	}
	manga.cover = html
		.select_first("div.page__poster img")
		.and_then(|img| image_attr(&img))
		.or(manga.cover.take());
	manga.description = html.select_first("div.page__text").and_then(|el| el.text());
	manga.authors = info_row(html, "Автор").map(|a| vec![a]);
	manga.artists = info_row(html, "Художник").map(|a| vec![a]);
	manga.status = parse_status(info_row(html, "Статус").as_deref());
	manga.url = Some(format!("{BASE_URL}{}", manga.key));

	let section = category(html);
	let mut tags = Vec::new();
	if let Some(section) = &section {
		tags.push(section.clone());
	}
	if let Some(links) = html.select("div.page__tags a") {
		tags.extend(links.filter_map(|a| a.text()));
	}

	let lower_tags = tags.iter().map(|t| t.to_lowercase()).collect::<Vec<_>>();
	// age label on the poster: 6+, 12+, 13+, 16+ or 18+
	let age = html
		.select_first(".page__poster .poster__label--age")
		.and_then(|el| el.text())
		.and_then(|text| text.trim().trim_end_matches('+').parse::<u8>().ok())
		.unwrap_or(0);
	manga.content_rating = if age >= 18
		|| lower_tags
			.iter()
			.any(|t| t.contains("хентай") || t.contains("порно"))
	{
		ContentRating::NSFW
	} else if age >= 16
		|| lower_tags
			.iter()
			.any(|t| t.contains("эротика") || t.contains("этти") || t.contains("экчи"))
	{
		ContentRating::Suggestive
	} else {
		ContentRating::Safe
	};

	let section = section.unwrap_or_default().to_lowercase();
	manga.viewer = if section.contains("манхв")
		|| section.contains("маньхуа")
		|| section.contains("manhwa")
		|| section.contains("manhua")
		|| lower_tags.iter().any(|t| t.contains("веб"))
	{
		Viewer::Webtoon
	} else if section.contains("манг") || section.contains("manga") {
		Viewer::RightToLeft
	} else {
		Viewer::LeftToRight
	};
	manga.tags = Some(tags);
}

/// Text that follows `window.<name> = ` in an inline script.
pub fn script_json(html: &Document, marker: &str) -> Option<String> {
	html.select("script")?
		.filter_map(|script| script.data().or_else(|| script.html()))
		.find_map(|data| {
			let start = data.find(marker)? + marker.len();
			let rest = data[start..].trim_start();
			let rest = rest.strip_prefix('=')?.trim_start();
			// the object ends where the next statement starts
			let end = rest.find("window.").unwrap_or(rest.len());
			let json = rest[..end].trim_end();
			let json = json.strip_suffix(';').unwrap_or(json).trim_end();
			Some(json.to_string())
		})
}

pub fn script_data<T: serde::de::DeserializeOwned>(html: &Document, marker: &str) -> Option<T> {
	serde_json::from_str(&script_json(html, marker)?).ok()
}

/// "5.12.2026" / "05.12.2026" → unix timestamp (UTC midnight).
pub fn parse_dmy(date: &str) -> Option<i64> {
	let mut parts = date.trim().split('.');
	let day: i64 = parts.next()?.parse().ok()?;
	let month: i64 = parts.next()?.parse().ok()?;
	let year: i64 = parts.next()?.parse().ok()?;
	if parts.next().is_some() || !(1..=31).contains(&day) || !(1..=12).contains(&month) {
		return None;
	}
	// days from civil (Howard Hinnant)
	let y = if month <= 2 { year - 1 } else { year };
	let era = y.div_euclid(400);
	let yoe = y - era * 400;
	let mp = (month + 9) % 12;
	let doy = (153 * mp + 2) / 5 + day - 1;
	let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
	Some((era * 146_097 + doe - 719_468) * 86_400)
}

/// First number after `prefix` in `text`, e.g. "Глава 12.5" → 12.5.
fn number_after(text: &str, prefix: &str) -> Option<f32> {
	let start = text.find(prefix)? + prefix.len();
	let rest = text[start..].trim_start();
	let end = rest
		.find(|c: char| !(c.is_ascii_digit() || c == '.'))
		.unwrap_or(rest.len());
	rest[..end].trim_end_matches('.').parse().ok()
}

pub fn chapter_number(title: &str, number: f32) -> Option<f32> {
	number_after(title, "Глава")
		.or_else(|| number_after(title, "#"))
		.or((number > 0.0).then_some(number))
}

/// Decodes the HTML entities that titles and RSS text come with
/// (twice, since some text arrives double-escaped, e.g. `&amp;quot;`).
pub fn unescape(text: &str) -> String {
	let once = unescape_once(text);
	if once.contains('&') && once != text {
		unescape_once(&once)
	} else {
		once
	}
}

fn unescape_once(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut rest = text;
	while let Some(amp) = rest.find('&') {
		out.push_str(&rest[..amp]);
		rest = &rest[amp..];
		let Some(semi) = rest[..rest.len().min(10)].find(';') else {
			out.push('&');
			rest = &rest[1..];
			continue;
		};
		let entity = &rest[1..semi];
		let decoded = match entity {
			"amp" => Some('&'),
			"quot" => Some('"'),
			"apos" => Some('\''),
			"lt" => Some('<'),
			"gt" => Some('>'),
			"nbsp" => Some(' '),
			"laquo" => Some('«'),
			"raquo" => Some('»'),
			"mdash" => Some('—'),
			"ndash" => Some('–'),
			_ => entity
				.strip_prefix("#x")
				.and_then(|hex| u32::from_str_radix(hex, 16).ok())
				.or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
				.and_then(char::from_u32),
		};
		match decoded {
			Some(c) => {
				out.push(c);
				rest = &rest[semi + 1..];
			}
			None => {
				out.push('&');
				rest = &rest[1..];
			}
		}
	}
	out.push_str(rest);
	out
}

pub fn parse_chapters(html: &Document) -> Result<Vec<Chapter>> {
	if html
		.select_first(".message-info__content:contains(не имеют доступа)")
		.is_some()
	{
		bail!("{ACCOUNT_REQUIRED}");
	}
	let Some(list) = script_data::<ChapterList>(html, "window.__DATA__") else {
		// a title without released chapters has no data block
		return Ok(Vec::new());
	};
	Ok(list
		.chapters
		.into_iter()
		.map(|chapter| {
			let title = unescape(chapter.title.trim());
			let key = format!("/reader/{}/{}", list.news_id, chapter.id);
			// `volume` defaults to 1 even when unknown; trust it only when the title shows it
			let volume_number = (chapter.volume > 0
				&& (title.starts_with(&format!("{} - ", chapter.volume))
					|| title.contains(&format!("Том {}", chapter.volume))))
			.then_some(chapter.volume as f32);
			Chapter {
				chapter_number: chapter_number(&title, chapter.number),
				volume_number,
				date_uploaded: parse_dmy(&chapter.date),
				url: Some(format!("{BASE_URL}{key}")),
				title: Some(title),
				key,
				..Default::default()
			}
		})
		.collect())
}

pub fn fetch_page_urls(guard: &Guard, chapter_key: &str) -> Result<Vec<String>> {
	let url = format!("{BASE_URL}{chapter_key}");
	let (html, final_url) = fetch_html(guard, || Ok(Request::get(&url)?))?;
	if final_url.is_some_and(|url| url.ends_with("/404.html")) {
		bail!("{CHAPTER_UNAVAILABLE}");
	}
	parse_page_urls(&html)
}

/// Page image urls from a reader page's `window.__DATA__`.
pub fn parse_page_urls(html: &Document) -> Result<Vec<String>> {
	let Some(data) = script_data::<PageList>(html, "window.__DATA__") else {
		let body = html
			.select_first("body")
			.and_then(|b| b.text())
			.unwrap_or_default();
		if body.contains("удален по требованию правообладателя") {
			bail!("{CHAPTER_REMOVED}");
		}
		bail!("{CHAPTER_UNAVAILABLE}");
	};
	let host = if use_ru_images() {
		data.host_ru.filter(|h| !h.is_empty()).unwrap_or(data.host)
	} else {
		data.host
	};
	Ok(data
		.images
		.into_iter()
		.map(|image| {
			if image.starts_with("http") {
				fix_image_host(image)
			} else {
				format!("https://{host}/comix/{}", image.trim_start_matches('/'))
			}
		})
		.collect())
}

/// Text between `start` and `end` tags of an RSS item.
fn between<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
	let from = text.find(start)? + start.len();
	let to = text[from..].find(end)? + from;
	Some(text[from..to].trim())
}

fn strip_cdata(text: &str) -> &str {
	text.strip_prefix("<![CDATA[")
		.and_then(|t| t.strip_suffix("]]>"))
		.unwrap_or(text)
}

/// The RSS feed is not behind the guard and is used as a fallback listing.
pub fn rss_manga() -> Result<Vec<Manga>> {
	let xml = Request::get(format!("{BASE_URL}/rss.xml"))?
		.header("Referer", REFERER)
		.timeout(REQUEST_TIMEOUT)
		.string()?;
	let mut entries: Vec<Manga> = Vec::new();
	for item in xml.split("<item>").skip(1) {
		let Some(url) = between(item, "<link>", "</link>") else {
			continue;
		};
		let Some(key) = to_key(url) else {
			continue;
		};
		if entries.iter().any(|m| m.key == key) {
			continue;
		}
		let title = between(item, "<title>", "</title>")
			.map(|t| unescape(strip_cdata(t)))
			.unwrap_or_default();
		let cover = between(item, "<media:content url=\"", "\"").map(|c| fix_image_host(c.into()));
		let description = between(item, "<description>", "</description>")
			.map(|d| unescape(&strip_cdata(d).replace("<br />", "\n")));
		entries.push(Manga {
			key,
			title: local_title(&title),
			cover,
			description,
			url: Some(url.into()),
			..Default::default()
		});
	}
	Ok(entries)
}
