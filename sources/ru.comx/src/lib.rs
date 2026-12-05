#![no_std]

mod guard;
mod helpers;
mod models;

use aidoku::{
	Chapter, DeepLinkHandler, DeepLinkResult, DynamicFilters, Filter, FilterValue, HashMap, Home,
	HomeComponent, HomeComponentValue, HomeLayout, HomePartialResult, ImageRequestProvider, Link,
	Listing, ListingProvider, Manga, MangaPageResult, MultiSelectFilter, Page, PageContent,
	PageContext, RangeFilter, Result, SortFilter, SortFilterDefault, Source, WebLoginHandler,
	alloc::{String, Vec, borrow::Cow, string::ToString, vec},
	helpers::uri::encode_uri_component,
	imports::{
		net::{Request, TimeUnit, set_rate_limit},
		std::{current_date, send_partial_result},
	},
	prelude::*,
};

use crate::helpers::{
	fetch_page_urls, get_html, parse_chapters, parse_details, parse_manga_list, post_sorted,
	rss_manga, script_json, site_request, to_key,
};
use crate::models::{XFilter, XFilterGroup};

const BASE_URL: &str = "https://com-x.life";
const REFERER: &str = "https://com-x.life/";
const LOGIN_KEY: &str = "login";
const IMAGE_HOST_KEY: &str = "ruImageHost";
/// Cookie set once the browser passes the site's anti-bot check.
const GUARD_COOKIE: &str = "__guard_trust";

const SORT_IDS: [&str; 6] = [
	"date",
	"editdate",
	"rating",
	"news_read",
	"comm_num",
	"ltitle",
];
const MIN_YEAR: i32 = 1980;

struct ComX {
	/// Browser check for requests the user is waiting on.
	guard: guard::Guard,
	/// `window.__XFILTER__` from the last catalog page, for the filter lists.
	xfilter: core::cell::RefCell<Option<String>>,
	/// Whether the first image request was already logged.
	logged_image: core::cell::Cell<bool>,
}

impl ComX {
	/// Main catalog (`/comix-read/`) in the given DLE sort order.
	fn catalog(&self, sort: &str, page: i32) -> Result<MangaPageResult> {
		let url = if page > 1 {
			format!("{BASE_URL}/comix-read/page/{page}/")
		} else {
			format!("{BASE_URL}/comix-read/")
		};
		let html = post_sorted(&self.guard, &url, sort, "desc", "cat_1")?;
		self.remember_xfilter(&html);
		parse_manga_list(&html)
	}

	/// Keeps the filter lists of a catalog page, so that loading the filters
	/// after Home doesn't need another request.
	fn remember_xfilter(&self, html: &aidoku::imports::html::Document) {
		if let Some(json) = script_json(html, "window.__XFILTER__") {
			*self.xfilter.borrow_mut() = Some(json);
		}
	}

	/// Filter lists: from the last catalog page, otherwise from a catalog POST
	/// (the same request Home makes). Never starts a WebView pass.
	fn xfilter(&self) -> Option<XFilter> {
		let cached = self.xfilter.borrow().clone();
		let json = match cached {
			Some(json) => {
				println!("[comx] filters: using lists from the last catalog page");
				json
			}
			None => {
				println!("[comx] filters: no catalog page yet, loading one");
				let url = format!("{BASE_URL}/comix-read/");
				let html =
					post_sorted(&guard::Guard::PASSIVE, &url, "rating", "desc", "cat_1").ok()?;
				let json = script_json(&html, "window.__XFILTER__")?;
				*self.xfilter.borrow_mut() = Some(json.clone());
				json
			}
		};
		serde_json::from_str(&json).ok()
	}

	/// "Новое" with the RSS feed as a fallback when the site check has not been passed.
	fn newest(&self, page: i32) -> Result<MangaPageResult> {
		match self.catalog("date", page) {
			Ok(result) => Ok(result),
			Err(_) if page == 1 => Ok(MangaPageResult {
				entries: rss_manga()?,
				has_next_page: false,
			}),
			Err(err) => Err(err),
		}
	}

	fn listing(id: &str, name: &str) -> Listing {
		Listing {
			id: id.into(),
			name: name.into(),
			..Default::default()
		}
	}

	fn scroller(title: &str, id: &str, entries: Vec<Manga>) -> HomeComponent {
		HomeComponent {
			title: Some(title.into()),
			subtitle: None,
			value: HomeComponentValue::Scroller {
				entries: entries.into_iter().map(Link::from).collect(),
				listing: Some(Self::listing(id, title)),
			},
		}
	}
}

fn current_year() -> i32 {
	(1970 + current_date() / 31_556_952) as i32
}

impl Source for ComX {
	fn new() -> Self {
		set_rate_limit(3, 1, TimeUnit::Seconds);
		Self {
			guard: guard::Guard::ACTIVE,
			xfilter: core::cell::RefCell::new(None),
			logged_image: core::cell::Cell::new(false),
		}
	}

	fn get_search_manga_list(
		&self,
		query: Option<String>,
		page: i32,
		filters: Vec<FilterValue>,
	) -> Result<MangaPageResult> {
		if let Some(query) = query.filter(|q| !q.trim().is_empty()) {
			let url = format!(
				"{BASE_URL}/search/{}/page/{page}/",
				encode_uri_component(query.trim())
			);
			return parse_manga_list(&get_html(&self.guard, &url)?);
		}

		let mut sort = "rating";
		let mut direction = "desc";
		let mut segments: Vec<String> = Vec::new();
		let max_year = current_year();
		let (mut year_from, mut year_to) = (MIN_YEAR, max_year);
		let mut has_year = false;

		for filter in filters {
			match filter {
				FilterValue::Sort {
					index, ascending, ..
				} => {
					sort = SORT_IDS.get(index as usize).copied().unwrap_or("rating");
					direction = if ascending { "asc" } else { "desc" };
				}
				FilterValue::MultiSelect {
					id,
					included,
					excluded,
				} => {
					if !included.is_empty() {
						segments.push(format!("{id}={}", included.join(",")));
					}
					if !excluded.is_empty() {
						segments.push(format!("exc_{id}={}", excluded.join(",")));
					}
				}
				FilterValue::Range { from, to, .. } => {
					if let Some(from) = from {
						year_from = (from as i32).clamp(MIN_YEAR, max_year);
						has_year = true;
					}
					if let Some(to) = to {
						year_to = (to as i32).clamp(MIN_YEAR, max_year);
						has_year = true;
					}
				}
				_ => {}
			}
		}

		if segments.is_empty() && !has_year {
			let url = if page > 1 {
				format!("{BASE_URL}/comix-read/page/{page}/")
			} else {
				format!("{BASE_URL}/comix-read/")
			};
			return parse_manga_list(&post_sorted(&self.guard, &url, sort, direction, "cat_1")?);
		}

		// without the year segments the filter page redirects back to the catalog
		segments.push(format!("y[from]={year_from}"));
		segments.push(format!("y[to]={year_to}"));
		let mut url = format!("{BASE_URL}/ComicList/{}/", segments.join("/"));
		if page > 1 {
			url.push_str(&format!("page/{page}/"));
		}
		parse_manga_list(&post_sorted(&self.guard, &url, sort, direction, "xfilter")?)
	}

	fn get_manga_update(
		&self,
		mut manga: Manga,
		needs_details: bool,
		needs_chapters: bool,
	) -> Result<Manga> {
		let html = get_html(&self.guard, &format!("{BASE_URL}{}", manga.key))?;

		if needs_details {
			parse_details(&html, &mut manga);
			if needs_chapters {
				send_partial_result(&manga);
			}
		}

		if needs_chapters {
			manga.chapters = Some(parse_chapters(&html)?);
		}

		Ok(manga)
	}

	fn get_page_list(&self, _manga: Manga, chapter: Chapter) -> Result<Vec<Page>> {
		Ok(fetch_page_urls(&self.guard, &chapter.key)?
			.into_iter()
			.map(|url| Page {
				content: PageContent::url(url),
				..Default::default()
			})
			.collect())
	}
}

impl ListingProvider for ComX {
	fn get_manga_list(&self, listing: Listing, page: i32) -> Result<MangaPageResult> {
		match listing.id.as_str() {
			"popular" => self.catalog("rating", page),
			"updated" => self.catalog("editdate", page),
			"new" => self.newest(page),
			_ => bail!("Com-X: неизвестный листинг"),
		}
	}
}

impl Home for ComX {
	fn get_home(&self) -> Result<HomeLayout> {
		// Sections load one after another; each is shown as soon as it is ready
		// and a failing section doesn't take the others down. Every request has
		// a timeout and the browser check is attempted at most once (later
		// sections hit the cooldown), so each section ends with data or an error.
		let mut components = Vec::new();
		let mut failed = false;
		for (title, id) in [
			("Популярное", "popular"),
			("Обновления", "updated"),
			("Новое", "new"),
		] {
			println!("[comx] home: section {id} start");
			let result = match id {
				"popular" => self.catalog("rating", 1),
				"updated" => self.catalog("editdate", 1),
				_ => self.newest(1),
			};
			match result {
				Ok(result) if !result.entries.is_empty() => {
					println!(
						"[comx] home: section {id} done, {} entries",
						result.entries.len()
					);
					let component = Self::scroller(title, id, result.entries);
					send_partial_result(&HomePartialResult::Component(component.clone()));
					components.push(component);
				}
				Ok(_) => {
					println!("[comx] home: section {id} done, empty");
				}
				Err(error) => {
					println!("[comx] home: section {id} failed: {error:?}");
					failed = true;
				}
			}
		}

		if components.is_empty() {
			// nothing from the site: show the open RSS feed with a hint
			println!("[comx] home: no sections, falling back to RSS");
			let mut rss = Self::scroller("Новое", "new", rss_manga()?);
			rss.subtitle = Some("Весь каталог: Настройки источника → Войти через сайт".into());
			components.push(rss);
		} else if failed && let Some(last) = components.last_mut() {
			last.subtitle =
				Some("Не все разделы загрузились: Настройки источника → Войти через сайт".into());
		}
		println!("[comx] home: done, {} sections", components.len());
		Ok(HomeLayout { components })
	}
}

fn multi_select(id: &'static str, title: &'static str, group: XFilterGroup, genre: bool) -> Filter {
	let (options, ids): (Vec<Cow<'static, str>>, Vec<Cow<'static, str>>) = group
		.values
		.into_iter()
		.filter(|v| !v.value.trim().is_empty())
		.map(|v| (v.value.into(), v.id.to_string().into()))
		.unzip();
	MultiSelectFilter {
		id: id.into(),
		title: Some(title.into()),
		is_genre: genre,
		can_exclude: true,
		uses_tag_style: genre,
		options,
		ids: Some(ids),
		..Default::default()
	}
	.into()
}

impl DynamicFilters for ComX {
	fn get_dynamic_filters(&self) -> Result<Vec<Filter>> {
		let mut filters: Vec<Filter> = vec![
			SortFilter {
				id: "sort".into(),
				title: Some("Сортировка".into()),
				can_ascend: true,
				options: vec![
					"Дате".into(),
					"Дате изменения".into(),
					"Популярности".into(),
					"Посещаемости".into(),
					"Комментариям".into(),
					"Алфавиту".into(),
				],
				default: Some(SortFilterDefault {
					index: 2,
					ascending: false,
				}),
				..Default::default()
			}
			.into(),
		];

		// genre/type lists live in the catalog page, which needs the site check
		if let Some(data) = self.xfilter() {
			let items = data.filter_items;
			if let Some(g) = items.g {
				filters.push(multi_select("g", "Жанры", g, true));
			}
			if let Some(cat) = items.category {
				filters.push(multi_select("p.cat", "Разделы", cat, false));
			}
			if let Some(t) = items.t {
				filters.push(multi_select("t", "Тип выпуска", t, false));
			}
			if let Some(st) = items.st {
				filters.push(multi_select("st", "Статус", st, false));
			}
		} else {
			filters.push(Filter::note(
				"Жанры и разделы появятся после входа: Настройки источника → Войти через сайт",
			));
		}

		filters.push(
			RangeFilter {
				id: "year".into(),
				title: Some("Год выпуска".into()),
				min: Some(MIN_YEAR as f32),
				max: Some(current_year() as f32),
				decimal: false,
				..Default::default()
			}
			.into(),
		);
		Ok(filters)
	}
}

impl ImageRequestProvider for ComX {
	fn get_image_request(&self, url: String, _context: Option<PageContext>) -> Result<Request> {
		// image hosts don't need cookies; the User-Agent is left to Aidoku (WebView UA)
		if !self.logged_image.replace(true) {
			println!("[comx] image: first request {url} with Referer {REFERER}, UA from Aidoku");
		}
		Ok(Request::get(url)?
			.header("Referer", REFERER)
			.timeout(helpers::REQUEST_TIMEOUT))
	}
}

/// `/123-slug.html` → whether it is a title page path.
fn is_title_path(path: &str) -> bool {
	let Some((id, slug)) = path
		.strip_prefix('/')
		.and_then(|p| p.strip_suffix(".html"))
		.and_then(|p| p.split_once('-'))
	else {
		return false;
	};
	!id.is_empty()
		&& id.bytes().all(|b| b.is_ascii_digit())
		&& !slug.is_empty()
		&& !slug.contains('/')
}

impl DeepLinkHandler for ComX {
	fn handle_deep_link(&self, url: String) -> Result<Option<DeepLinkResult>> {
		let Some(path) = to_key(&url) else {
			return Ok(None);
		};
		if path == url {
			// not one of the site's hosts
			return Ok(None);
		}
		let path = path
			.split(['#', '?'])
			.next()
			.unwrap_or_default()
			.to_string();

		if is_title_path(&path) {
			return Ok(Some(DeepLinkResult::Manga { key: path }));
		}

		// /reader/{newsId}/{chapterId}: DLE redirects ?newsid= to the title page
		let mut parts = path.split('/').filter(|p| !p.is_empty());
		if let (Some("reader"), Some(news_id), Some(chapter_id)) =
			(parts.next(), parts.next(), parts.next())
			&& news_id.bytes().all(|b| b.is_ascii_digit())
			&& chapter_id.bytes().all(|b| b.is_ascii_digit())
		{
			let manga_key = site_request(Request::get(format!(
				"{BASE_URL}/index.php?newsid={news_id}"
			))?)
			.send()
			.ok()
			.and_then(|response| response.get_url())
			.and_then(|final_url| to_key(&final_url))
			.filter(|key| is_title_path(key));
			if let Some(manga_key) = manga_key {
				return Ok(Some(DeepLinkResult::Chapter {
					manga_key,
					key: format!("/reader/{news_id}/{chapter_id}"),
				}));
			}
		}

		Ok(None)
	}
}

impl WebLoginHandler for ComX {
	fn handle_web_login(&self, key: String, cookies: HashMap<String, String>) -> Result<bool> {
		// Aidoku stores these cookies under the login key; helpers attach them to requests
		let passed = key == LOGIN_KEY && cookies.contains_key(GUARD_COOKIE);
		if passed {
			// the fresh cookie from the login must not be shadowed by an older WebView one
			guard::clear();
		}
		Ok(passed)
	}
}

register_source!(
	ComX,
	ListingProvider,
	Home,
	DynamicFilters,
	ImageRequestProvider,
	DeepLinkHandler,
	WebLoginHandler
);

#[cfg(test)]
mod tests {
	use super::*;
	use crate::helpers::{chapter_number, local_title, unescape};
	use aidoku_test::aidoku_test;

	#[aidoku_test]
	fn parses_titles_and_numbers() {
		assert_eq!(
			local_title("Chainsaw Man / Человек-бензопила"),
			"Человек-бензопила"
		);
		assert_eq!(local_title("Без оригинала"), "Без оригинала");
		assert_eq!(
			chapter_number("Человек-бензопила - Глава 158", 0.0),
			Some(158.0)
		);
		assert_eq!(chapter_number("Batman #12.5: Extra", 3.0), Some(12.5));
		assert_eq!(chapter_number("Экстра", 4.0), Some(4.0));
		assert_eq!(chapter_number("Экстра", 0.0), None);
		assert_eq!(
			unescape("&quot;Тест&quot; &amp; &#039;x&#039;"),
			"\"Тест\" & 'x'"
		);
	}

	#[aidoku_test]
	fn deep_links() {
		let source = ComX::new();
		assert_eq!(
			source
				.handle_deep_link(
					"https://com-x.life/11082-chelovek-benzopila-2-2026.html#chapters".into()
				)
				.unwrap(),
			Some(DeepLinkResult::Manga {
				key: "/11082-chelovek-benzopila-2-2026.html".into()
			})
		);
		assert_eq!(
			source
				.handle_deep_link("https://ru.com-x.life/34820-test.html".into())
				.unwrap(),
			Some(DeepLinkResult::Manga {
				key: "/34820-test.html".into()
			})
		);
		assert_eq!(
			source
				.handle_deep_link("https://example.com/34820-test.html".into())
				.unwrap(),
			None
		);
		assert_eq!(
			source
				.handle_deep_link("https://com-x.life/comix-read/".into())
				.unwrap(),
			None
		);
	}

	// Markup below mirrors the structure of com-x.life pages (December 2026).
	const CATALOG: &str = r##"<html><head><title>Каталог</title></head><body>
		<div id="dle-content">
			<div class="readed"><img src="data:image/gif;base64,R0lGOD" data-src="https://rus.com-x.life/uploads/mini/mid/ec/a.webp">
				<h3 class="readed__title"><a href="https://com-x.life/9514-magicheskaya-bitva-reads.html">Jujutsu Kaisen / Магическая битва</a></h3></div>
			<div class="readed"><img src="data:image/gif;base64,R0lGOD" data-src="https://rus.com-x.life/uploads/mini/mid/c0/b.webp">
				<h3 class="readed__title"><a href="https://com-x.life/34819-pust-hotja-by.html">Пусть хотя бы моя деревня</a></h3></div>
		</div>
		<div class="pagination__pages"><span>1</span><a href="/comix-read/page/2/">2</a></div>
	</body></html>"##;

	const TITLE: &str = r##"<html><head><title>Бэтмен '89</title></head><body>
		<div class="speedbar ws-nowrap"><a href="/">Главная</a> » <a href="/comix-read/">Каталог</a> » <a href="/comix-read/dc/">DC Comics</a> » Бэтмен '89</div>
		<div id="dle-content">
			<header class="page__header"><div class="d-flex ai-center"><h1 class="flex-grow-1">Бэтмен '89</h1></div>
				<h2 class="page__title-original">Batman '89</h2></header>
			<div class="page__poster img-wide"><span class="poster__label poster__label--age poster__label--lg">12+</span>
				<img src="https://rus.com-x.life/uploads/posts/2021-08/batman.jpg"></div>
			<ul class="page__list"><li><div>Год:</div><a href="/y/2021/">2021</a></li><li><div>Издатель:</div>DC Comics</li>
				<li><div>Тип выпуска:</div>Лимитка</li><li><div>Статус:</div>Завершён</li>
				<li><div>Автор:</div><a href="/a/">Sam Hamm</a></li></ul>
			<div class="page__text">Продолжение фильма Тима Бёртона.</div>
			<div class="page__tags d-flex"><a href="/t/1/">супергероика</a>, <a href="/t/2/">экшен</a></div>
			<div class="page__chapters-list"><h2 class="page__chapters-title">Читать комикс</h2><div class="comix__fullstory"></div>
				<script>window.__DATA__ = {"news_id":8429,"chapters":[{"id":397059,"title":"# 5","number":5,"volume":1,"date":"5.12.2026"},{"id":397057,"title":"# 3","number":7,"volume":1,"date":"05.11.2021"},{"id":621784,"title":"30 - 272 Эпилог","number":272,"volume":30,"date":"12.03.2024"},{"id":1119199,"title":"Том 1 Глава 1: Рёмэн &quot;Сукуна&quot;","number":1,"volume":1,"date":"01.01.2020"}],"limit":30,"readed":[]};</script></div>
		</div></body></html>"##;

	const READER: &str = r##"<html><head><title>Читать</title></head><body><script>
		window.__DATA__ = {"is_logged":false,"images":["8429/397055/1796090617_0.68059600.jpg","8429/397055/1796090617_1.jpg"],"host":"img.com-x.life","host_ru":"rus.com-x.life","pages":2,"news_id":8429};
		window.__COMMENTS__ = {"list":[],"count":2};
	</script></body></html>"##;

	#[aidoku_test]
	fn parses_catalog() {
		let html = aidoku::imports::html::Html::parse_with_url(CATALOG, BASE_URL).unwrap();
		let result = crate::helpers::parse_manga_list(&html).unwrap();
		assert!(result.has_next_page);
		assert_eq!(result.entries.len(), 2);
		let first = &result.entries[0];
		assert_eq!(first.key, "/9514-magicheskaya-bitva-reads.html");
		assert_eq!(first.title, "Магическая битва");
		assert_eq!(
			first.cover.as_deref(),
			Some("https://img.com-x.life/uploads/mini/mid/ec/a.webp")
		);
	}

	#[aidoku_test]
	fn parses_title_page() {
		let html = aidoku::imports::html::Html::parse_with_url(TITLE, BASE_URL).unwrap();
		let mut manga = Manga {
			key: "/8429-batman-89-betmen-89.html".into(),
			..Default::default()
		};
		crate::helpers::parse_details(&html, &mut manga);
		assert_eq!(manga.title, "Бэтмен '89");
		assert_eq!(manga.status, aidoku::MangaStatus::Completed);
		assert_eq!(manga.viewer, aidoku::Viewer::LeftToRight);
		assert_eq!(manga.content_rating, aidoku::ContentRating::Safe);
		assert_eq!(manga.authors, Some(vec!["Sam Hamm".into()]));
		assert_eq!(
			manga.cover.as_deref(),
			Some("https://img.com-x.life/uploads/posts/2021-08/batman.jpg")
		);
		let tags = manga.tags.unwrap();
		assert_eq!(tags[0], "DC Comics");
		assert!(tags.iter().any(|t| t == "экшен"));

		let chapters = crate::helpers::parse_chapters(&html).unwrap();
		assert_eq!(chapters.len(), 4);
		assert_eq!(chapters[0].key, "/reader/8429/397059");
		assert_eq!(chapters[0].chapter_number, Some(5.0));
		// "number" is unreliable on the site, the title wins
		assert_eq!(chapters[1].chapter_number, Some(3.0));
		assert_eq!(chapters[1].volume_number, None);
		assert_eq!(chapters[2].chapter_number, Some(272.0));
		assert_eq!(chapters[2].volume_number, Some(30.0));
		assert_eq!(chapters[3].chapter_number, Some(1.0));
		assert_eq!(chapters[3].volume_number, Some(1.0));
		assert_eq!(
			chapters[3].title.as_deref(),
			Some("Том 1 Глава 1: Рёмэн \"Сукуна\"")
		);
		assert_eq!(chapters[0].date_uploaded, Some(1_796_428_800)); // 2026-12-05
		assert_eq!(chapters[1].date_uploaded, Some(1_636_070_400)); // 2021-11-05
		assert_eq!(crate::helpers::parse_dmy("01.01.1970"), Some(0));
		assert_eq!(crate::helpers::parse_dmy("29.02.2024"), Some(1_709_164_800));
	}

	#[aidoku_test]
	fn parses_reader() {
		let html = aidoku::imports::html::Html::parse(READER).unwrap();
		let pages = crate::helpers::parse_page_urls(&html).unwrap();
		assert_eq!(
			pages,
			vec![
				"https://img.com-x.life/comix/8429/397055/1796090617_0.68059600.jpg",
				"https://img.com-x.life/comix/8429/397055/1796090617_1.jpg",
			]
		);
	}

	/// What Aidoku 0.9.1 does when it decodes a `DefaultValue::Int`:
	/// `Int32(UInt32)` on the zigzag value, which traps above `Int32.max`.
	fn swift_int32_decodable(value: i32) -> bool {
		let zigzag = ((value << 1) ^ (value >> 31)) as u32;
		zigzag <= i32::MAX as u32
	}

	#[aidoku_test]
	fn timestamps_are_not_stored_as_int() {
		// the crash: a current unix time does not survive Aidoku's Int32 decoding
		assert!(!swift_int32_decodable(1_796_458_305));
		assert!(swift_int32_decodable(1_000_000));
		assert!(matches!(
			crate::guard::timestamp_value(1_796_458_305),
			aidoku::imports::defaults::DefaultValue::String(ref s) if s == "1796458305"
		));
	}

	#[aidoku_test]
	fn manga_and_chapters_serialize() {
		let html = aidoku::imports::html::Html::parse_with_url(TITLE, BASE_URL).unwrap();
		let mut manga = Manga {
			key: "/8429-batman-89-betmen-89.html".into(),
			..Default::default()
		};
		crate::helpers::parse_details(&html, &mut manga);
		manga.chapters = Some(crate::helpers::parse_chapters(&html).unwrap());

		let bytes = aidoku::postcard::to_allocvec(&manga).unwrap();
		let decoded: Manga = aidoku::postcard::from_bytes(&bytes).unwrap();
		assert_eq!(decoded, manga);
		for chapter in decoded.chapters.unwrap() {
			// Swift decodes dates as Int64 seconds and numbers as Float
			assert!(chapter.date_uploaded.is_some_and(|d| d > 0));
			assert!(
				chapter
					.chapter_number
					.is_none_or(|n| n.is_finite() && n >= 0.0)
			);
			assert!(
				chapter
					.volume_number
					.is_none_or(|n| n.is_finite() && n >= 0.0)
			);
		}
	}
}
