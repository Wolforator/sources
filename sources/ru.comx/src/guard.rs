//! Passing the site's browser check in a hidden WebView.
//!
//! When a request lands on the challenge page, the site is loaded once in a
//! background WebView; its JavaScript passes the check and sets
//! `__guard_trust`. That cookie (and the WebView's User-Agent, which the
//! cookie is bound to) is then sent with the retried request.
//!
//! The WebView has its own cookie store, separate from the requests the
//! source makes, so the cookie is read with `get_cookies` and attached by hand.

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

/// Seconds to wait for the cookie after starting the load.
const TIMEOUT_SECS: i32 = 15;
/// After a failure, don't start the WebView again for this long, so a screen
/// that makes several requests doesn't open one WebView per request.
const COOLDOWN_SECS: i64 = 5 * 60;

/// Cookie and User-Agent from a previous WebView pass, if any.
pub fn stored() -> Option<(String, Option<String>)> {
	let cookie = defaults_get::<String>(COOKIE_KEY).filter(|c| !c.is_empty())?;
	let user_agent = defaults_get::<String>(UA_KEY).filter(|ua| !ua.is_empty());
	Some((cookie, user_agent))
}

/// Forgets the WebView cookie, e.g. after a manual web login replaced it.
pub fn clear() {
	defaults_set(COOKIE_KEY, DefaultValue::Null);
	defaults_set(UA_KEY, DefaultValue::Null);
	defaults_set(FAILED_AT_KEY, DefaultValue::Null);
}

fn in_cooldown() -> bool {
	defaults_get::<i32>(FAILED_AT_KEY)
		.is_some_and(|failed_at| current_date() - i64::from(failed_at) < COOLDOWN_SECS)
}

/// Tries once to pass the check in a background WebView.
/// Returns true when a fresh `__guard_trust` cookie was stored.
pub fn solve() -> bool {
	if in_cooldown() {
		println!("[comx] guard: skipped, last WebView attempt failed less than 5 min ago");
		return false;
	}
	let webview = WebView::new();
	// The source WebView keeps its cookie store between runs: drop the old
	// guard cookie so that any cookie found below was set by this pass.
	if let Ok(cookies) = webview.get_cookies() {
		for cookie in cookies.into_iter().filter(|c| c.name == GUARD_COOKIE) {
			let _ = webview.delete_cookie(cookie);
		}
	}
	let user_agent = webview
		.eval("navigator.userAgent")
		.ok()
		.filter(|ua| !ua.is_empty());
	println!(
		"[comx] guard: challenge hit, loading {REFERER} in WebView, WebView UA = {}",
		user_agent.as_deref().unwrap_or("<unknown>")
	);

	// `load` rather than `load_blocking`: waiting for the load has no timeout
	// and would hang forever if the navigation fails.
	let started = Request::get(REFERER)
		.map_err(|e| format!("{e:?}"))
		.and_then(|request| webview.load(request).map_err(|e| format!("{e:?}")));
	if let Err(error) = started {
		println!("[comx] guard: WebView load failed: {error}");
		defaults_set(FAILED_AT_KEY, DefaultValue::Int(current_date() as i32));
		return false;
	}

	for second in 1..=TIMEOUT_SECS {
		sleep(1);
		let cookie = webview.get_cookies().ok().and_then(|cookies| {
			cookies
				.into_iter()
				.find(|c| c.name == GUARD_COOKIE && c.domain.contains("com-x.life"))
		});
		let Some(cookie) = cookie else {
			continue;
		};
		println!(
			"[comx] guard: {GUARD_COOKIE} received after {second} s (domain {}, expires {:?})",
			cookie.domain, cookie.expires_date
		);
		defaults_set(COOKIE_KEY, DefaultValue::String(cookie.value));
		match user_agent {
			Some(ua) => defaults_set(UA_KEY, DefaultValue::String(ua)),
			None => defaults_set(UA_KEY, DefaultValue::Null),
		}
		defaults_set(FAILED_AT_KEY, DefaultValue::Null);
		return true;
	}

	println!(
		"[comx] guard: no {GUARD_COOKIE} after {TIMEOUT_SECS} s, falling back to manual login"
	);
	defaults_set(FAILED_AT_KEY, DefaultValue::Int(current_date() as i32));
	false
}

/// Describes the User-Agent a request goes out with, for the log.
pub fn describe_user_agent(explicit: Option<&str>) -> String {
	match explicit {
		Some(ua) => format!("explicit (WebView pass) = {ua}"),
		None => "not set by source, Aidoku adds its default WebView UA".to_string(),
	}
}
