//! Content is plain JSON: an entry's fields are an object, a blocks field
//! is a list of `{ "id", "type", "fields" }` and a relation a list of ids.

use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::schema::{
	Choice, Column, ColumnKind, Component, Field, FieldKind, Holds, LinkKind,
	Schema,
};

pub(crate) mod relations;
pub mod richtext;
#[cfg(test)]
pub(crate) mod tests;
mod validate;

pub(crate) use relations::Target;
pub(crate) use relations::asset_folders;
pub(crate) use relations::drop_links;
pub(crate) use relations::links_of;
pub(crate) use relations::relations;
pub(crate) use validate::Live;
pub(crate) use validate::check_default;
pub(crate) use validate::check_link;
pub(crate) use validate::is_empty;
pub(crate) use validate::safe_url;
pub(crate) use validate::takes;
#[cfg(any(test, feature = "craft"))]
pub(crate) use validate::valid_date;
pub use validate::valid_email;
pub use validate::validate;
pub(crate) use validate::validate_fields;
pub(crate) use validate::validate_live;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldError {
	/// `body.0.label`: field handles and block positions
	pub path: String,
	pub message: String,
}

impl FieldError {
	pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
		Self {
			path: path.into(),
			message: message.into(),
		}
	}
}

fn error(errors: &mut Vec<FieldError>, path: &str, message: &str) {
	errors.push(FieldError::new(path, message));
}

/// The kind of a link value, `{ "type": "entry", "value": 5, … }`.
pub(crate) fn link_kind(link: &Value) -> Option<LinkKind> {
	link.get("type").and_then(|t| LinkKind::deserialize(t).ok())
}

/// Whether a link has no target yet; the studio keeps one while an
/// editor picks it, saving leaves it out.
pub(crate) fn link_is_empty(link: &Value) -> bool {
	link.get("value").is_none_or(|v| v.is_null() || v == "")
}

pub(crate) fn new_block_id() -> String {
	let n: u64 = rand::rng().random();
	format!("{n:016x}")
}

/// A component in the value of a field: a block, a block embedded in a
/// rich text, the fields of a group. `at` is where in the value, the
/// position of a block (`2`, of an item `2.block`) or none for a group.
pub(crate) struct Inner<'a> {
	pub comp: &'a Component,
	pub fields: &'a Value,
	pub at: Option<String>,
	/// a block switched off (`"enabled": false`) isn't on the website
	pub enabled: bool,
}

impl Inner<'_> {
	/// The path of its fields: `body.2.` for a block, `grid.2.block.` for
	/// the block of an item, `seo.` for a group.
	pub(crate) fn prefix(&self, path: &str) -> String {
		match &self.at {
			Some(at) => format!("{path}.{at}."),
			None => format!("{path}."),
		}
	}
}

/// The components in the value of a field, as [`FieldKind::holds`] says;
/// blocks of unknown types are left out.
pub(crate) fn inner<'a>(
	schema: &'a Schema,
	field: &'a Field,
	value: &'a Value,
) -> Vec<Inner<'a>> {
	let block = |at: String, b: &'a Value| {
		let comp = schema.get(b["type"].as_str()?)?;
		Some(Inner {
			comp,
			fields: &b["fields"],
			at: Some(at),
			enabled: b["enabled"] != false,
		})
	};
	match field.kind.holds() {
		Holds::Nothing => vec![],
		Holds::Blocks => value
			.as_array()
			.into_iter()
			.flatten()
			.enumerate()
			.filter_map(|(i, b)| block(i.to_string(), b))
			.collect(),
		Holds::Items => value
			.as_array()
			.into_iter()
			.flatten()
			.enumerate()
			.filter_map(|(i, item)| block(format!("{i}.block"), &item["block"]))
			.collect(),
		// the position in the document, embeds keep the block in `attrs`
		Holds::RichText => value["content"]
			.as_array()
			.into_iter()
			.flatten()
			.enumerate()
			.filter(|(_, n)| n["type"] == "embed")
			.filter_map(|(i, n)| block(i.to_string(), &n["attrs"]))
			.collect(),
		Holds::Group(component) => schema
			.get(component)
			.filter(|_| !value.is_null())
			.map(|comp| Inner {
				comp,
				fields: value,
				at: None,
				enabled: true,
			})
			.into_iter()
			.collect(),
	}
}

/// Like [`inner`], the components and their fields to change.
pub(crate) fn inner_mut<'a>(
	schema: &'a Schema,
	field: &Field,
	value: &'a mut Value,
) -> Vec<(&'a Component, &'a mut Value)> {
	let blocks: Vec<&mut Value> = match field.kind.holds() {
		Holds::Nothing => return vec![],
		Holds::Blocks => match value {
			Value::Array(list) => list.iter_mut().collect(),
			_ => return vec![],
		},
		Holds::RichText => richtext::blocks_mut(value),
		Holds::Items => match value {
			Value::Array(items) => items
				.iter_mut()
				.filter_map(|i| i.get_mut("block"))
				.collect(),
			_ => return vec![],
		},
		Holds::Group(component) => {
			return match schema.get(component) {
				Some(c) if !value.is_null() => vec![(c, value)],
				_ => vec![],
			};
		}
	};
	blocks
		.into_iter()
		.filter_map(|b| {
			let comp = schema.get(b["type"].as_str()?)?;
			Some((comp, &mut b["fields"]))
		})
		.collect()
}

/// Calls `f` with the fields of every component in the content: first the
/// entry's own, then those of each block and group, depth first.
pub(crate) fn walk_mut(
	schema: &Schema,
	comp: &Component,
	fields: &mut Value,
	f: &mut impl FnMut(&Component, &mut Map<String, Value>),
) {
	let Value::Object(obj) = fields else { return };
	f(comp, obj);

	for field in &comp.fields {
		let Some(value) = obj.get_mut(&field.handle) else {
			continue;
		};
		for (c, fields) in inner_mut(schema, field, value) {
			walk_mut(schema, c, fields, f);
		}
	}
}

/// What the fields of a new entry or block start with: their defaults,
/// a group's inside its object.
pub(crate) fn defaults(
	schema: &Schema,
	comp: &Component,
) -> Map<String, Value> {
	comp.fields
		.iter()
		.filter_map(|f| Some((f.handle.clone(), default_of(schema, f)?)))
		.collect()
}

/// The default of a field, of a group the defaults of its fields.
pub(crate) fn default_of(schema: &Schema, field: &Field) -> Option<Value> {
	if let Some(v) = &field.default {
		return Some(v.clone());
	}
	let FieldKind::Group { component } = &field.kind else {
		return None;
	};
	let d = defaults(schema, schema.get(component)?);
	(!d.is_empty()).then_some(Value::Object(d))
}

/// `fields` with the defaults of the fields it doesn't have; one that is
/// there, also empty, stays as it is.
pub(crate) fn with_defaults(
	schema: &Schema,
	comp: &Component,
	fields: &Value,
) -> Value {
	let mut out = match fields {
		Value::Object(o) => o.clone(),
		Value::Null => Map::new(),
		// validate says what is wrong
		_ => return fields.clone(),
	};
	for (handle, v) in defaults(schema, comp) {
		out.entry(handle).or_insert(v);
	}
	Value::Object(out)
}

/// Markdown to html, raw html in it is dropped (editors write text) and
/// links and images only point to the web or the site.
pub(crate) fn markdown_html(md: &str) -> String {
	use pulldown_cmark::{Event, Options, Parser, Tag, html};
	let safe = |url: &str| safe_url(url) || url.starts_with("mailto:");
	let parser = Parser::new_ext(
		md,
		Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
	)
	.filter(|e| !matches!(e, Event::Html(_) | Event::InlineHtml(_)))
	.map(|e| match e {
		Event::Start(Tag::Link {
			link_type,
			dest_url,
			title,
			id,
		}) if !safe(&dest_url) => Event::Start(Tag::Link {
			link_type,
			dest_url: "#".into(),
			title,
			id,
		}),
		Event::Start(Tag::Image {
			link_type,
			dest_url,
			title,
			id,
		}) if !safe(&dest_url) => Event::Start(Tag::Image {
			link_type,
			dest_url: "".into(),
			title,
			id,
		}),
		e => e,
	});
	let mut out = String::new();
	html::push_html(&mut out, parser);
	out
}

/// The text of markdown without its signs, a line per paragraph.
pub fn markdown_text(md: &str) -> String {
	use pulldown_cmark::{Event, Parser, TagEnd};
	let mut out = String::new();
	for e in Parser::new(md) {
		match e {
			Event::Text(t) | Event::Code(t) => out.push_str(&t),
			Event::SoftBreak | Event::HardBreak => out.push(' '),
			Event::End(
				TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item,
			) => out.push('\n'),
			_ => {}
		}
	}
	out.trim().to_string()
}

/// The texts of a texts field with the code's text where none is saved.
pub(crate) fn texts_of(
	keys: &[(String, String)],
	value: &Value,
) -> Map<String, Value> {
	keys.iter()
		.map(|(key, default)| {
			let text = value[key].as_str().filter(|t| !t.is_empty());
			(key.clone(), Value::from(text.unwrap_or(default)))
		})
		.collect()
}

/// The fields of an entry of type `from` as one of type `to`: a field
/// stays when `to` has one of the same handle and kind, the rest goes.
pub(crate) fn convert(
	from: &Component,
	to: &Component,
	fields: &Value,
) -> Value {
	fn kind<'a>(c: &'a Component, handle: &str) -> Option<&'a FieldKind> {
		c.field(handle).map(|f| &f.kind)
	}
	let same = |h: &str| kind(from, h).is_some_and(|k| kind(to, h) == Some(k));
	let out = fields.as_object().cloned().unwrap_or_default();
	Value::Object(out.into_iter().filter(|(k, _)| same(k)).collect())
}

/// The fields of another site after a save of `saved` as type `to`: of
/// type `from` they are converted first, then the shared ones taken.
pub(crate) fn follow(
	schema: &Schema,
	from: &str,
	to: &Component,
	saved: &Value,
	theirs: &Value,
) -> Value {
	let converted = match schema.entry_type(from) {
		Some(from) if from.handle != to.handle => convert(from, to, theirs),
		_ => theirs.clone(),
	};
	share(to, saved, &converted)
}

/// The fields of `into` with the shared (not translatable) ones taken
/// from `from`, so every site has the same shared values.
pub(crate) fn share(comp: &Component, from: &Value, into: &Value) -> Value {
	let mut out = into.as_object().cloned().unwrap_or_default();
	for f in comp.fields.iter().filter(|f| !f.translatable) {
		match from.get(&f.handle) {
			Some(v) => out.insert(f.handle.clone(), v.clone()),
			None => out.remove(&f.handle),
		};
	}
	Value::Object(out)
}

/// A row of `entry_values`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IndexValue {
	pub field: String,
	pub text: Option<String>,
	pub num: Option<f64>,
}

/// The values of the indexed fields of an entry.
pub(crate) fn index_values(
	comp: &Component,
	fields: &Value,
) -> Vec<IndexValue> {
	comp.fields
		.iter()
		.filter(|f| f.indexed)
		.filter_map(|f| {
			let v = fields.get(&f.handle)?;
			let (text, num) = match v {
				Value::String(s) => (Some(s.clone()), None),
				Value::Number(n) => (None, n.as_f64()),
				Value::Bool(b) => (None, Some(*b as u8 as f64)),
				_ => return None,
			};
			Some(IndexValue {
				field: f.handle.clone(),
				text,
				num,
			})
		})
		.collect()
}
