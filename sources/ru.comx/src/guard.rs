//! Passing the site's browser check in a hidden WebView.
//!
//! When a request lands on the challenge page, the site is loaded once in a
//! background WebView; its JavaScript passes the check and sets
//! `__guard_trust`. That cookie (and the WebView's User-Agent, which the
//! cookie is bound to) is stored and sent with every site request until the
//! site asks for the check again.
//!
//! The WebView has its own cookie store, separate from the requests the
//! source makes, so the cookie is read with `get_cookies` and attached by hand.
//! Every pass uses a fresh WebView that is dropped when the pass ends
//! (the scheme that worked on an iPhone in v2).

use aidoku::{
	alloc::{String, string::ToString},
	imports::{
		defaults::{DefaultValue, defaults_get, defaults_set},
		js::WebView,
		net::Request,
		std::{current_date, sleep},
	},
	prelude::*,
};

use crate::{GUARD_COOKIE, REFERER};

/// `__guard_trust` value obtained by the WebView.
const COOKIE_KEY: &str = "guard.cookie";
/// User-Agent of the WebView that obtained [`COOKIE_KEY`].
const UA_KEY: &str = "guard.userAgent";
/// Unix time of the last failed attempt.
const FAILED_AT_KEY: &str = "guard.failedAt";
/// Unix time of the last successful pass.
const SOLVED_AT_KEY: &str = "guard.solvedAt";
/// Image host the site picked for this client (`cx_imghost` cookie: img / rus).
const IMAGE_HOST_KEY: &str = "guard.imageHost";
/// Cookie in which the site tells the browser which image host to use.
pub const IMAGE_HOST_COOKIE: &str = "cx_imghost";

/// The image host the site picked during the last WebView pass.
pub fn stored_image_host() -> Option<String> {
	defaults_get::<String>(IMAGE_HOST_KEY).filter(|h| !h.is_empty())
}

/// Seconds to wait for the cookie after starting the load
/// (it took 5 s on an iPhone).
const TIMEOUT_SECS: i32 = 15;
/// After a failure, don't start the WebView again for this long, so a screen
/// that makes several requests doesn't open one WebView per request.
const COOLDOWN_SECS: i64 = 60;

/// Cookie and User-Agent from a previous WebView pass, if any.
pub fn stored() -> Option<(String, Option<String>)> {
	let cookie = defaults_get::<String>(COOKIE_KEY).filter(|c| !c.is_empty())?;
	let user_agent = defaults_get::<String>(UA_KEY).filter(|ua| !ua.is_empty());
	Some((cookie, user_agent))
}

/// Forgets the WebView cookie, e.g. after a manual web login replaced it.
pub fn clear() {
	for key in [
		COOKIE_KEY,
		UA_KEY,
		FAILED_AT_KEY,
		SOLVED_AT_KEY,
		IMAGE_HOST_KEY,
	] {
		defaults_set(key, DefaultValue::Null);
	}
}

fn seconds_since(key: &str) -> Option<i64> {
	let at = defaults_get::<String>(key)?.parse::<i64>().ok()?;
	Some(current_date() - at)
}

/// A unix time as a defaults value.
///
/// Stored as a string: Aidoku 0.9.1 decodes `DefaultValue::Int` as a
/// zigzag `Int32` with an overflowing conversion, so any int of magnitude
/// 2^30 or more (every current timestamp) crashes the app.
pub fn timestamp_value(unix_time: i64) -> DefaultValue {
	DefaultValue::String(unix_time.to_string())
}

fn mark(key: &str) {
	defaults_set(key, timestamp_value(current_date()));
}

/// Describes the User-Agent a request goes out with, for the log.
pub fn describe_user_agent(explicit: Option<&str>) -> String {
	match explicit {
		Some(ua) => format!("explicit (WebView pass) = {ua}"),
		None => "not set by source, Aidoku adds its default WebView UA".to_string(),
	}
}

/// Passes the site's browser check. Each pass makes its own WebView.
pub struct Guard {
	/// Whether a blocked request may start a WebView pass at all.
	active: bool,
}

impl Guard {
	/// For requests the user is waiting on: may start a WebView pass.
	pub const ACTIVE: Guard = Guard { active: true };
	/// For background requests (e.g. filter lists): never starts a WebView.
	pub const PASSIVE: Guard = Guard { active: false };

	/// Tries once to pass the check in a background WebView.
	/// Returns true when a `__guard_trust` cookie was stored.
	pub fn solve(&self) -> bool {
		if !self.active {
			println!("[comx] guard: background request, not starting a WebView pass");
			return false;
		}
		if seconds_since(FAILED_AT_KEY).is_some_and(|s| s < COOLDOWN_SECS) {
			println!(
				"[comx] guard: skipped, last WebView attempt failed less than {COOLDOWN_SECS} s ago"
			);
			return false;
		}

		let webview = WebView::new();
		let find_cookie = || {
			webview.get_cookies().ok().and_then(|cookies| {
				cookies
					.into_iter()
					.find(|c| c.name == GUARD_COOKIE && c.domain.contains("com-x.life"))
			})
		};

		// The source WebView keeps its cookies between passes. The old cookie is
		// not deleted (the store may still be applying the deletion when the
		// page loads); a cookie counts as new when its value changed.
		let previous = find_cookie().map(|c| c.value);
		let user_agent = webview
			.eval("navigator.userAgent")
			.ok()
			.filter(|ua| !ua.is_empty());
		println!(
			"[comx] guard: challenge hit, loading {REFERER} in a new WebView, WebView UA = {}, previous {GUARD_COOKIE}: {}",
			user_agent.as_deref().unwrap_or("<unknown>"),
			if previous.is_some() {
				"present"
			} else {
				"none"
			}
		);

		// `load` rather than `load_blocking`: waiting for the load has no timeout
		// and would hang forever if the navigation fails.
		let started = Request::get(REFERER)
			.map_err(|e| format!("{e:?}"))
			.and_then(|request| webview.load(request).map_err(|e| format!("{e:?}")));
		if let Err(error) = started {
			println!("[comx] guard: WebView load failed: {error}");
			mark(FAILED_AT_KEY);
			return false;
		}

		let mut found = None;
		for second in 1..=TIMEOUT_SECS {
			sleep(1);
			if let Some(cookie) = find_cookie().filter(|c| Some(&c.value) != previous.as_ref()) {
				println!(
					"[comx] guard: new {GUARD_COOKIE} after {second} s (domain {}, expires {:?})",
					cookie.domain, cookie.expires_date
				);
				found = Some(cookie.value);
				break;
			}
		}
		if found.is_none()
			&& let Some(cookie) = find_cookie()
		{
			// The page loaded without a new check: the WebView's cookie is still
			// valid for its UA and IP. The retry of the request will confirm it.
			println!(
				"[comx] guard: no new {GUARD_COOKIE} after {TIMEOUT_SECS} s, using the WebView's existing one"
			);
			found = Some(cookie.value);
		}

		let image_host = webview.get_cookies().ok().and_then(|cookies| {
			cookies
				.into_iter()
				.find(|c| c.name == IMAGE_HOST_COOKIE)
				.map(|c| c.value)
		});
		// the WebView is dropped (destroyed) at the end of this function

		let Some(cookie) = found else {
			println!(
				"[comx] guard: no {GUARD_COOKIE} after {TIMEOUT_SECS} s, falling back to manual login"
			);
			mark(FAILED_AT_KEY);
			return false;
		};

		// Session cookie (expires None): kept in source defaults and sent with
		// every request until the site asks for the check again.
		defaults_set(COOKIE_KEY, DefaultValue::String(cookie));
		match user_agent {
			Some(ua) => defaults_set(UA_KEY, DefaultValue::String(ua)),
			None => defaults_set(UA_KEY, DefaultValue::Null),
		}
		println!(
			"[comx] guard: site image host {IMAGE_HOST_COOKIE} = {}",
			image_host.as_deref().unwrap_or("<none>")
		);
		if let Some(host) = image_host {
			defaults_set(IMAGE_HOST_KEY, DefaultValue::String(host));
		}
		defaults_set(FAILED_AT_KEY, DefaultValue::Null);
		mark(SOLVED_AT_KEY);
		true
	}
}
