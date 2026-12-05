use aidoku::alloc::{String, Vec};
use serde::Deserialize;

/// `window.__DATA__` on a title page.
#[derive(Deserialize)]
pub struct ChapterList {
	pub news_id: i64,
	#[serde(default)]
	pub chapters: Vec<ChapterItem>,
}

#[derive(Deserialize)]
pub struct ChapterItem {
	pub id: i64,
	pub title: String,
	#[serde(default)]
	pub number: f32,
	#[serde(default)]
	pub volume: i32,
	#[serde(default)]
	pub date: String,
}

/// `window.__DATA__` on a reader page.
#[derive(Deserialize)]
pub struct PageList {
	pub host: String,
	#[serde(default)]
	pub host_ru: Option<String>,
	pub images: Vec<String>,
}

/// `window.__XFILTER__` on the catalog page.
#[derive(Deserialize)]
pub struct XFilter {
	pub filter_items: XFilterItems,
}

#[derive(Deserialize)]
pub struct XFilterItems {
	#[serde(rename = "p.cat")]
	pub category: Option<XFilterGroup>,
	pub g: Option<XFilterGroup>,
	pub t: Option<XFilterGroup>,
	pub st: Option<XFilterGroup>,
}

#[derive(Deserialize)]
pub struct XFilterGroup {
	pub values: Vec<XFilterValue>,
}

#[derive(Deserialize)]
pub struct XFilterValue {
	pub id: i64,
	pub value: String,
}
