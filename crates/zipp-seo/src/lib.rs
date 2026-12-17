//! SEO for zipp like the Craft plugin meierlabs-seo, as a plugin: one
//! line turns it on, the npm package `meierlabs-seo` (`<Seo>`,
//! `seoRoutes`) works unchanged.
//!
//! ```ignore
//! Schema::new()
//!     // ...
//!     .entry("page", "Page", [Field::text("intro"), seo_field("seo")])
//!     .plugin(
//!         Seo::new().entry_type(
//!             "page",
//!             SeoDefaults::new().description_from("intro"),
//!         ),
//!     )
//! ```
//!
//! The global settings (site name, title pattern, description, image,
//! robots, structured data) are the single `seoSettings`, so editors
//! change them with drafts. Defaults per section and entry type are code:
//! which fields the description and image come from, the sitemap, and
//! values editors override per section and entry type in `seoSettings`
//! (title pattern, description, image, robots, sitemap). Every value comes
//! from the first place that has one: the entry's SEO field, its entry
//! type (settings, then code), its section (settings, then code), the
//! global settings. Every entry gets `seoJson` and `seo` in GraphQL, the
//! root `seoJson` and `seo` (`siteId:` or `site:`); the website proxies the
//! sitemaps and robots.txt.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use zipp::{Choice, Field, FieldKind, Schema, Section};

pub mod api;
#[cfg(test)]
mod api_tests;
mod graphql;
mod json_ld;
mod plugin;
mod resolve;
mod routes;
mod sitemap;
#[cfg(test)]
mod tests;

pub use plugin::seo_field;

/// The single of the global SEO settings.
pub(crate) const SEO_SETTINGS: &str = "seoSettings";
/// The block of the organization in the global settings.
pub(crate) const SEO_ORGANIZATION: &str = "seoOrganization";
/// The block of a day's opening hours.
pub(crate) const SEO_OPENING_HOURS: &str = "seoOpeningHours";
/// The block of the settings of a section or an entry type.
pub(crate) const SEO_OVERRIDE: &str = "seoOverride";

pub(crate) const ROBOTS: &[(&str, &str)] = &[
	("index, follow", "Index, follow links"),
	("noindex, follow", "No index, follow links"),
	("index, nofollow", "Index, don't follow links"),
	("noindex, nofollow", "No index, don't follow links"),
];

/// schema.org types of the organization, local businesses get opening
/// hours, coordinates and a price range.
pub(crate) const ORGANIZATION_TYPES: &[(&str, bool)] = &[
	("Organization", false),
	("Corporation", false),
	("LocalBusiness", true),
	("ProfessionalService", true),
	("MedicalBusiness", true),
	("MedicalClinic", true),
	("Physician", true),
	("Dentist", true),
	("LegalService", true),
	("FinancialService", true),
	("RealEstateAgent", true),
	("Store", true),
	("Restaurant", true),
	("LodgingBusiness", true),
	("EducationalOrganization", false),
	("NGO", false),
	("GovernmentOrganization", false),
	("Person", false),
];

const DAYS: &[&str] = &[
	"Monday",
	"Tuesday",
	"Wednesday",
	"Thursday",
	"Friday",
	"Saturday",
	"Sunday",
];

/// The SEO of a site, added with `Schema::plugin(Seo::new())`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seo {
	/// by section handle
	pub sections: BTreeMap<String, SeoDefaults>,
	/// by entry type handle, they win over their section
	pub types: BTreeMap<String, SeoDefaults>,
	/// entries per sitemap file
	pub sitemap_page_size: usize,
}

/// Defaults of a section or an entry type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeoDefaults {
	/// like `{title} | {siteName}`, also `{sectionName}`
	pub title_pattern: Option<String>,
	pub description: Option<String>,
	pub robots: Option<String>,
	/// a text field the title comes from instead of the entry's title,
	/// like SEOmatic's "from field"
	pub title_from: Option<String>,
	/// a field the description comes from, `pageIntro.text` inside a group
	pub description_from: Option<String>,
	/// an images field the image comes from
	pub image_from: Option<String>,
	/// whether the section is in the sitemap
	pub sitemap: bool,
}

impl Default for SeoDefaults {
	fn default() -> Self {
		Self {
			title_pattern: None,
			description: None,
			robots: None,
			title_from: None,
			description_from: None,
			image_from: None,
			sitemap: true,
		}
	}
}

impl Default for Seo {
	fn default() -> Self {
		Self {
			sections: BTreeMap::new(),
			types: BTreeMap::new(),
			sitemap_page_size: 2000,
		}
	}
}

impl Seo {
	pub fn new() -> Self {
		Self::default()
	}

	/// The plugin of a schema. What calls it only runs with the plugin on.
	pub(crate) fn of(schema: &Schema) -> &Self {
		schema.plugin_of::<Self>().expect("the seo plugin is on")
	}

	pub fn section(mut self, handle: &str, defaults: SeoDefaults) -> Self {
		self.sections.insert(handle.into(), defaults);
		self
	}

	pub fn entry_type(mut self, handle: &str, defaults: SeoDefaults) -> Self {
		self.types.insert(handle.into(), defaults);
		self
	}
}

impl SeoDefaults {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn title_pattern(mut self, pattern: &str) -> Self {
		self.title_pattern = Some(pattern.into());
		self
	}

	pub fn description(mut self, text: &str) -> Self {
		self.description = Some(text.into());
		self
	}

	pub fn robots(mut self, robots: &str) -> Self {
		self.robots = Some(robots.into());
		self
	}

	pub fn title_from(mut self, path: &str) -> Self {
		self.title_from = Some(path.into());
		self
	}

	pub fn description_from(mut self, path: &str) -> Self {
		self.description_from = Some(path.into());
		self
	}

	pub fn image_from(mut self, path: &str) -> Self {
		self.image_from = Some(path.into());
		self
	}

	/// Leaves the section out of the sitemap.
	pub fn no_sitemap(mut self) -> Self {
		self.sitemap = false;
		self
	}
}

/// The single `seoSettings` with its blocks.
fn add_settings(schema: Schema) -> Schema {
	let robots = || Field::dropdown("robots", ROBOTS.iter().copied());
	let types = ORGANIZATION_TYPES.iter().map(|(t, _)| (*t, *t));
	schema
		.section(Section::single(SEO_SETTINGS, SEO_SETTINGS).name("SEO"))
		.entry(
			SEO_SETTINGS,
			"SEO",
			[
				Field::text("siteName").translatable().label(
					"Site name, set it: else the name of the site (Deutsch)",
				),
				Field::text("titlePattern")
					.translatable()
					.label("Title pattern, empty: {title} | {siteName}"),
				Field::text("description")
					.multiline()
					.max(300)
					.translatable(),
				Field::images("image").max(1).label("Image for sharing"),
				robots().label("Robots, empty: index, follow"),
				Field::text("twitterHandle").label("X handle"),
				Field::text("robotsTxt")
					.multiline()
					.translatable()
					.label("robots.txt, empty: allow everything"),
				Field::group("organization", SEO_ORGANIZATION)
					.label("Structured data"),
				Field::blocks("overrides", [SEO_OVERRIDE])
					.translatable()
					.label("Per section and entry type"),
			],
		)
		.block(
			SEO_ORGANIZATION,
			"Organization",
			[
				Field::dropdown("type", types).label("Type"),
				Field::text("name"),
				Field::text("alternateName"),
				Field::text("legalName"),
				Field::text("description").multiline(),
				Field::text("url").label("URL, empty: the site"),
				Field::images("logo").max(1),
				Field::images("image").max(1),
				Field::text("email"),
				Field::text("telephone"),
				Field::text("street"),
				Field::text("postalCode"),
				Field::text("locality"),
				Field::text("region"),
				Field::text("country"),
				Field::number("latitude"),
				Field::number("longitude"),
				Field::text("priceRange"),
				Field::blocks("openingHours", [SEO_OPENING_HOURS]),
				Field::text("sameAs")
					.multiline()
					.label("Profiles, one url per line"),
				Field::text("creatorName").label("Made by"),
				Field::dropdown(
					"creatorType",
					[("Organization", "Organization"), ("Person", "Person")],
				),
				Field::text("creatorUrl"),
			],
		)
		.block(
			SEO_OVERRIDE,
			"Section or entry type",
			[
				// the options come from the sections, see `finish`
				Field::dropdown("appliesTo", []).required().label("For"),
				Field::text("titlePattern")
					.label("Title pattern, like {title} – Events | {siteName}"),
				Field::text("description").multiline().max(300),
				Field::images("image").max(1).label("Image for sharing"),
				robots(),
				Field::dropdown(
					"sitemap",
					[("yes", "In the sitemap"), ("no", "Not in the sitemap")],
				),
			],
		)
		.block(
			SEO_OPENING_HOURS,
			"Opening hours",
			[
				Field::dropdown("day", DAYS.iter().map(|d| (*d, *d)))
					.required(),
				Field::text("opens").required().label("Opens (09:00)"),
				Field::text("closes").required().label("Closes (18:00)"),
			],
		)
}

/// The choice of the sections with pages and their entry types in the
/// settings, once the schema has them all.
fn add_targets(mut schema: Schema) -> Schema {
	let mut options = vec![];
	let mut types = vec![];
	for s in &schema.sections {
		if s.uri.is_none() && s.type_uris.is_empty() {
			continue;
		}
		options.push(Choice::new(
			&format!("section:{}", s.handle),
			&format!("Section {}", s.name),
		));
		for t in &s.types {
			if !types.contains(t) {
				types.push(t.clone());
			}
		}
	}
	for t in types {
		let name = schema.get(&t).map_or(t.clone(), |c| c.name.clone());
		options.push(Choice::new(
			&format!("type:{t}"),
			&format!("Entry type {name}"),
		));
	}
	let field = schema
		.components
		.iter_mut()
		.find(|c| c.handle == SEO_OVERRIDE)
		.and_then(|c| c.fields.iter_mut().find(|f| f.handle == "appliesTo"));
	if let Some(FieldKind::Dropdown { options: o, .. }) =
		field.map(|f| &mut f.kind)
	{
		*o = options;
	}
	schema
}
