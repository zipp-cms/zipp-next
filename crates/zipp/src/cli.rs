use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::{Parser, Subcommand};
use rusqlite::Connection;

#[cfg(feature = "craft")]
use crate::craft;
use crate::db::Db;
use crate::migrate::{self, Migration, Migrations, Rename, apply};
use crate::{Schema, assets, auth, client, graphql};

/// The error of a command, printed before zipp exits.
pub(super) type CmdError = Box<dyn std::error::Error + Send + Sync>;
pub(super) type CmdResult = Result<(), CmdError>;

#[derive(Debug, Parser)]
pub(super) struct Opts {
	#[arg(long, env = "ZIPP_DB", default_value = "zipp.db")]
	pub(super) db: PathBuf,
	#[command(subcommand)]
	pub(super) cmd: Cmd,
}

#[derive(Debug, clap::Args)]
pub(super) struct ServeArgs {
	#[arg(long, env = "ZIPP_LISTEN", default_value = "127.0.0.1:8090")]
	pub(super) listen: String,
	/// Where uploaded files go
	#[arg(long, env = "ZIPP_FILES", default_value = "files")]
	pub(super) files: PathBuf,
	/// Where the cms is, e.g. `https://cms.example.com`: put before asset
	/// urls in GraphQL when the frontend runs on another domain, and
	/// before the links in mails
	#[arg(long, env = "ZIPP_PUBLIC_URL", default_value = "")]
	pub(super) public_url: String,
	/// The url of a site for crelte and `url` in GraphQL:
	/// `--site-url de=https://example.ch`, repeat for each site (in the
	/// environment separated by commas)
	#[arg(long, env = "ZIPP_SITE_URL", value_delimiter = ',')]
	pub(super) site_url: Vec<String>,
	/// A file with an OpenRouter api key, turns on the AI chat
	#[arg(long, env = "ZIPP_OPENROUTER_KEY_FILE")]
	pub(super) openrouter_key_file: Option<PathBuf>,
	/// A site that may show the studio in a frame, like a dashboard:
	/// `--frame-ancestor https://dash.example.com`, repeat for more
	#[arg(long, env = "ZIPP_FRAME_ANCESTOR", value_delimiter = ',')]
	pub(super) frame_ancestor: Vec<String>,
	/// A proxy in front of the cms, like the server of the frontend that
	/// forwards a form: its `X-Forwarded-For` names the visitor (for the
	/// limits of logins and forms). `--trusted-proxy 127.0.0.1`, a
	/// network like `172.16.0.0/12` too, repeat for more; without one
	/// the header is ignored
	#[arg(long, env = "ZIPP_TRUSTED_PROXY", value_delimiter = ',')]
	pub(super) trusted_proxy: Vec<client::Proxy>,
	/// A backup a day into this folder (and at the start when the last
	/// one is older), see `backup`
	#[arg(long, env = "ZIPP_BACKUP_DIR")]
	pub(super) backup_dir: Option<PathBuf>,
	/// How many backups of `--backup-dir` stay
	#[arg(long, env = "ZIPP_BACKUP_KEEP", default_value_t = 14)]
	pub(super) backup_keep: usize,
	/// A token frontends send to GraphQL as `Authorization: Bearer` that
	/// reads everything; admins make tokens that read some sections and
	/// sites in the studio, like Craft's schemas. Never empty: an empty
	/// `Bearer` would match it
	#[arg(
		long,
		env = "ZIPP_GRAPHQL_TOKEN",
		hide_env_values = true,
		value_parser = clap::builder::NonEmptyStringValueParser::new()
	)]
	pub(super) graphql_token: Option<String>,
	/// Development: GraphQL is open without a token when there is no
	/// `--graphql-token`
	#[arg(long, env = "ZIPP_DEV")]
	pub(super) dev: bool,
	/// Search engines may not index, like a staging site: noindex on
	/// every page and a robots.txt that disallows everything (always so
	/// in development)
	#[arg(long, env = "ZIPP_NOINDEX")]
	pub(super) noindex: bool,
	#[command(flatten)]
	pub(super) mail: MailArgs,
}

/// Where mails go, see [`crate::mail`].
#[derive(Debug, clap::Args)]
pub(super) struct MailArgs {
	/// The SMTP server for mails:
	/// `smtp://user:pass@mail.example.ch:587?tls=required`, `smtps://`
	/// for TLS; without it mails are only logged
	#[arg(long, env = "ZIPP_SMTP_URL", hide_env_values = true)]
	pub(super) smtp_url: Option<String>,
	/// The sender of the mails: `Website <cms@example.ch>`
	#[arg(long, env = "ZIPP_MAIL_FROM")]
	pub(super) mail_from: Option<String>,
}

impl MailArgs {
	pub(super) fn mailer(&self) -> Result<crate::mail::Mailer, String> {
		match (&self.smtp_url, &self.mail_from) {
			(Some(url), Some(from)) => crate::mail::Mailer::smtp(url, from),
			(Some(_), None) => Err("--smtp-url needs --mail-from".into()),
			(None, _) => Ok(Default::default()),
		}
	}
}

// parsed once at the start, its size doesn't matter
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub(super) enum Cmd {
	/// Apply new migrations and serve the api and the studio.
	Serve(ServeArgs),
	/// Write a migration from the schema in code to `migrations/`.
	Makemigration {
		/// A rename instead of remove and add: `old=new` for a component,
		/// `component.old=new` for a field
		#[arg(long)]
		rename: Vec<String>,
		#[arg(long)]
		name: Option<String>,
		/// An empty data migration, for a step in Rust
		#[arg(long, requires = "name", conflicts_with = "rename")]
		data: bool,
	},
	/// Print the TypeScript types of the content.
	Types,
	/// What CI runs before a deploy: the schema, whether the migrations
	/// are up to date, and the GraphQL queries of frontends against the
	/// schema (`--queries ../frontend/src/queries`, `.graphql` files).
	Check {
		#[arg(long)]
		queries: Vec<PathBuf>,
	},
	/// Import a Craft site into a database without content: the JSON of
	/// zipp's `craft/export.php` and the files of its volumes.
	#[cfg(feature = "craft")]
	ImportCraft {
		export: PathBuf,
		/// Where uploaded files go, like `serve --files`
		#[arg(long, default_value = "files")]
		files: PathBuf,
		/// The folder of a volume: `--volume default=craft/web/assets`,
		/// with the name of its asset folder before a colon
		/// (`timetables=Stundenpläne:dir`, `default=:dir` for none)
		#[arg(long)]
		volume: Vec<String>,
		/// A site of Craft for a site of zipp: `--site default=de`,
		/// without it they match by handle
		#[arg(long)]
		site: Vec<String>,
	},
	/// Put assets into the folders of the fields that use them, like
	/// uploads in the studio (`{slug}` the entry's): after an import or
	/// when a field got a folder. Assets of several entries stay.
	SortAssets,
	/// Add a studio user or set a new password and role, reads the
	/// password from stdin. Without a role the user is an admin.
	User {
		email: String,
		#[arg(long)]
		role: Option<String>,
		/// The display name; the slug follows it while the user has none
		/// of a name (`user-4`)
		#[arg(long)]
		name: Option<String>,
	},
	/// Send a test mail, to check `--smtp-url` and `--mail-from`.
	Mail {
		to: String,
		#[command(flatten)]
		mail: MailArgs,
	},
	/// Back up the database and the files into a new folder of `dir`,
	/// also while the server runs. Unchanged files are hard links to
	/// the last backup.
	Backup {
		#[arg(env = "ZIPP_BACKUP_DIR")]
		dir: PathBuf,
		#[arg(long, env = "ZIPP_FILES", default_value = "files")]
		files: PathBuf,
		/// Remove all but the last n backups after it
		#[arg(long)]
		keep: Option<usize>,
	},
	/// Replace the database and the files with a backup (a folder that
	/// `backup` wrote). The server has to be stopped.
	Restore {
		backup: PathBuf,
		#[arg(long, env = "ZIPP_FILES", default_value = "files")]
		files: PathBuf,
	},
}

/// See [`Cmd::Backup`].
pub(super) fn backup(
	db: &Path,
	files: &Path,
	dir: &Path,
	keep: Option<usize>,
) -> CmdResult {
	let w = crate::backup::backup(db, files, dir, crate::db::now())?;
	println!(
		"Wrote {}: the database, {} files copied, {} unchanged linked",
		w.dir.display(),
		w.copied,
		w.linked
	);
	if let Some(keep) = keep {
		let removed = crate::backup::prune(dir, keep)?;
		for path in removed {
			println!("Removed {}", path.display());
		}
	}
	Ok(())
}

/// See [`Cmd::Restore`].
pub(super) fn restore(db: &Path, files: &Path, from: &Path) -> CmdResult {
	crate::backup::restore(from, db, files)?;
	println!(
		"Restored {} into {} and {}",
		from.display(),
		db.display(),
		files.display()
	);
	Ok(())
}

/// See [`Cmd::Mail`].
pub(super) fn test_mail(to: &str, args: &MailArgs) -> CmdResult {
	// the transport's pool lives in the runtime
	tokio::runtime::Runtime::new().unwrap().block_on(async {
		let mailer = args.mailer()?;
		if !mailer.configured() {
			return Err("no --smtp-url, the mail would only be logged".into());
		}
		let mail = crate::mail::test_mail(to);
		mailer.send(mail).await?;
		println!("sent to {to} over {}", mailer.server().unwrap_or("?"));
		Ok(())
	})
}

pub(super) fn makemigration(
	schema: &Schema,
	migrations: &Migrations,
	renames: &[String],
	name: Option<&str>,
	data: bool,
) -> CmdResult {
	let renames = renames
		.iter()
		.map(|r| Rename::parse(r))
		.collect::<Result<Vec<_>, _>>()?;
	let dir = &migrations.dir;
	let migrations = migrations.load()?;
	let last = migrations
		.last()
		.map(|m| m.schema.clone())
		.unwrap_or_default();

	let ops = migrate::diff(&last, schema, &renames)?;
	if data {
		// the step works on the schema of its file
		if !ops.is_empty() {
			return Err("The schema changed since the last migration, run \
				`makemigration` first"
				.into());
		}
		let name = migrate::next_name(&migrations, name);
		write_migration(dir, &name, true, ops, schema)?;
		print!("{}", data_stub(&name));
		return Ok(());
	}
	if ops.is_empty() {
		println!("No changes");
		return Ok(());
	}

	let name = migrate::next_name(&migrations, name);
	println!("Migration {name}:");
	for op in &ops {
		println!("{}", op.describe());
	}
	if ops.iter().any(|o| o.describe().starts_with('!')) {
		println!(
			"Content marked with ! is deleted. If something was renamed, \
			pass --rename instead."
		);
	}

	write_migration(dir, &name, false, ops, schema)
}

fn write_migration(
	dir: &Path,
	name: &str,
	data: bool,
	ops: Vec<migrate::Op>,
	schema: &Schema,
) -> CmdResult {
	let m = Migration {
		name: name.into(),
		data,
		ops,
		schema: schema.clone(),
		step: None,
	};
	fs::create_dir_all(dir)?;
	fs::write(dir.join(format!("{name}.json")), m.to_file())?;
	Ok(())
}

/// What to add to the cms crate for a new data migration.
fn data_stub(name: &str) -> String {
	let step = step_name(name);
	format!(
		"Data migration {name}, register its step:

	Cms::new(schema(), zipp::migrations!())
		.data_migration(\"{name}\", {step})

use zipp::migrate::{{Content, DataResult, DataTx}};

fn {step}(tx: &DataTx) -> DataResult {{
	tx.each(\"<entry type or block>\", |c: &mut Content| {{
		Ok(())
	}})
}}
"
	)
}

/// The fn of a step: the name of its file without the number, as a Rust
/// name (`0003_split-names` is `split_names`).
fn step_name(name: &str) -> String {
	let step = name.split_once('_').map_or("", |(_, n)| n);
	let step: String = step
		.chars()
		.map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
		.collect();
	match step.chars().next() {
		None => "data_step".into(),
		Some(c) if c.is_ascii_digit() => format!("step_{step}"),
		Some(_) => step,
	}
}

pub(super) fn save_user(
	schema: &Schema,
	db_path: &Path,
	email: &str,
	role: Option<&str>,
	name: Option<&str>,
) -> CmdResult {
	crate::users::check_role(schema, role)?;
	print!("Password: ");
	io::stdout().flush().ok();
	let mut password = String::new();
	io::stdin().lock().read_line(&mut password)?;
	let password = password.trim_end_matches(['\n', '\r']);
	if let Some(e) = crate::users::password_error(password) {
		return Err(format!("The password: {e}").into());
	}

	let db = Db::open(db_path)?;
	store_user(&db.conn(), email, password, role, name)?;
	println!("Saved {email} as {}", role.unwrap_or("admin"));
	Ok(())
}

/// The user of [`save_user`] with its name, if one is given.
fn store_user(
	conn: &Connection,
	email: &str,
	password: &str,
	role: Option<&str>,
	name: Option<&str>,
) -> crate::error::Result<()> {
	let id = auth::add_user(conn, email, password, role)?;
	if let Some(name) = name {
		crate::users::set_name(conn, id, name)?;
	}
	Ok(())
}

/// See [`Cmd::ImportCraft`].
#[cfg(feature = "craft")]
pub(super) fn import_craft(
	schema: &Schema,
	db_path: &Path,
	migrations: &Migrations,
	export: &Path,
	files: PathBuf,
	volumes: &[String],
	sites: &[String],
) -> CmdResult {
	let pair = |s: &String, what: &str| {
		s.split_once('=')
			.map(|(a, b)| (a.to_string(), b.to_string()))
			.ok_or_else(|| format!("--{what} {s:?} needs <craft>=<…>"))
	};
	let opts = craft::Options {
		sites: sites
			.iter()
			.map(|s| pair(s, "site"))
			.collect::<Result<_, _>>()?,
		volumes: volumes
			.iter()
			.map(|v| pair(v, "volume").map(|(h, d)| (h, volume(&d))))
			.collect::<Result<_, _>>()?,
	};
	let json = fs::read_to_string(export)
		.map_err(|e| format!("{}: {e}", export.display()))?;
	let export: craft::Export =
		serde_json::from_str(&json).map_err(|e| format!("the export: {e}"))?;

	let files = assets::files_dir(files)?;
	let db = Db::open(db_path)?;
	let migrations = migrations.load()?;
	apply::up_to_date(&db.conn(), &migrations, schema)?;

	let report = craft::import(&db.conn(), schema, &files, &export, &opts)?;
	for s in &report.skipped {
		println!("skipped {s}");
	}
	println!(
		"Imported {} entries and {} assets, {} skipped",
		report.entries,
		report.assets,
		report.skipped.len()
	);
	Ok(())
}

/// See [`Cmd::SortAssets`].
pub(super) fn sort_assets(
	schema: &Schema,
	db_path: &Path,
	migrations: &Migrations,
) -> CmdResult {
	let db = Db::open(db_path)?;
	apply::up_to_date(&db.conn(), &migrations.load()?, schema)?;
	let sorted = assets::sort_assets(&db.conn(), schema)?;
	println!(
		"Moved {} assets into their fields' folders, {} of several entries stay",
		sorted.moved, sorted.shared
	);
	Ok(())
}

/// `[folder:]dir` of `--volume`, see [`Cmd::ImportCraft`].
#[cfg(feature = "craft")]
fn volume(s: &str) -> craft::Volume {
	let (folder, dir) = match s.split_once(':') {
		Some((f, d)) => (Some(f.to_string()), d),
		None => (None, s),
	};
	craft::Volume {
		dir: PathBuf::from(dir),
		folder,
	}
}

/// See [`Cmd::Check`]; the schema itself is checked before every command.
pub(super) fn check(
	schema: Schema,
	db: &Path,
	migrations: &Migrations,
	queries: &[PathBuf],
) -> CmdResult {
	let mut mistakes = 0;

	let files = migrations.read()?;
	let changes = migrate::unmigrated(&files, &schema)?;
	if changes.is_empty() {
		println!("ok   migrations are up to date");
	} else {
		mistakes += 1;
		println!("FAIL the schema changed since the last migration:");
		for op in &changes {
			println!("       {}", op.describe());
		}
	}
	for wrong in migrations.unmatched(&files) {
		mistakes += 1;
		println!("FAIL {wrong}");
	}
	// a database that is there, read only: what the next start applies
	if db.exists() {
		let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
		let conn = rusqlite::Connection::open_with_flags(db, flags)?;
		for m in &files {
			if !migrate::apply::is_applied(&conn, &m.name)? {
				let data = if m.data { " (data)" } else { "" };
				println!("new  {}{data} runs on the next start", m.name);
			}
		}
	}

	let db = Db::memory()?;
	let gql = graphql::build(
		Arc::new(schema),
		db,
		String::new(),
		Default::default(),
	)?;
	let runtime = tokio::runtime::Runtime::new().unwrap();
	let mut files = vec![];
	for dir in queries {
		graphql_files(dir, &mut files)
			.map_err(|e| format!("{}: {e}", dir.display()))?;
	}
	for file in files {
		let query = fs::read_to_string(&file)?;
		let errors = runtime.block_on(graphql::check_query(&gql, &query));
		if errors.is_empty() {
			println!("ok   {}", file.display());
			continue;
		}
		mistakes += 1;
		println!("FAIL {}", file.display());
		for e in errors {
			println!("       {e}");
		}
	}

	match mistakes {
		0 => Ok(()),
		n => Err(format!("{n} mistakes").into()),
	}
}

fn graphql_files(path: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
	if path.is_file() {
		out.push(path.to_path_buf());
		return Ok(());
	}
	let mut entries: Vec<_> = fs::read_dir(path)?.collect::<io::Result<_>>()?;
	entries.sort_by_key(|e| e.path());
	for e in entries {
		let p = e.path();
		if p.is_dir() {
			graphql_files(&p, out)?;
		} else if p.extension().is_some_and(|x| x == "graphql") {
			out.push(p);
		}
	}
	Ok(())
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
