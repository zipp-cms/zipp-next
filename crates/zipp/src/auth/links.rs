//! One-time links of a user, `/admin/password/<token>` and
//! `/admin/login-as/<token>`: an invite (a user without a password sets
//! one), a password reset (asked for on the login page or made by an
//! admin) and logging in as a user, for admins, like Craft's
//! impersonation. A link works once; a new one of the same kind ends the
//! one before.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::Session;
use crate::db::{DAY_MS, HOUR_MS, MINUTE_MS, now, random_token, token_hash};
use crate::error::{Error, Result};
use crate::mail::Mail;
use crate::{Schema, Site};

/// What a link does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Kind {
	/// a new user sets their password, a week long
	Invite,
	/// a new password, an hour long
	Reset,
	/// an admin logs in as the user, ten minutes long
	LoginAs,
}

impl Kind {
	fn as_str(self) -> &'static str {
		match self {
			Self::Invite => "invite",
			Self::Reset => "reset",
			Self::LoginAs => "loginAs",
		}
	}

	fn parse(s: &str) -> Option<Self> {
		[Self::Invite, Self::Reset, Self::LoginAs]
			.into_iter()
			.find(|k| k.as_str() == s)
	}

	/// How long it works.
	pub(crate) fn duration_ms(self) -> i64 {
		match self {
			Self::Invite => 7 * DAY_MS,
			Self::Reset => HOUR_MS,
			Self::LoginAs => HOUR_MS / 6,
		}
	}

	/// The page of the studio that opens it.
	pub(crate) fn path(self, token: &str) -> String {
		match self {
			Self::LoginAs => format!("/admin/login-as/{token}"),
			_ => format!("/admin/password/{token}"),
		}
	}
}

/// A valid link.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Link {
	pub user_id: i64,
	pub kind: Kind,
	pub created_by: Option<i64>,
	pub created_at: i64,
	pub expires_at: i64,
}

/// A new link of a user, the one of the same kind before ends; its token.
pub(crate) fn create_link(
	conn: &Connection,
	user_id: i64,
	kind: Kind,
	created_by: Option<i64>,
) -> Result<(String, i64)> {
	conn.execute("DELETE FROM user_links WHERE expires_at < ?1", [now()])?;
	conn.execute(
		"DELETE FROM user_links WHERE user_id = ?1 AND kind = ?2",
		params![user_id, kind.as_str()],
	)?;
	let token = random_token();
	let expires_at = now() + kind.duration_ms();
	conn.execute(
		"INSERT INTO user_links
		(token_hash, user_id, kind, created_by, created_at, expires_at)
		VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
		params![
			token_hash(&token),
			user_id,
			kind.as_str(),
			created_by,
			now(),
			expires_at
		],
	)?;
	Ok((token, expires_at))
}

/// A new link of a user, see [`create_link`], with its full url: the url
/// and when it ends.
pub(crate) fn new_link(
	conn: &Connection,
	public_url: &str,
	user_id: i64,
	kind: Kind,
	created_by: Option<i64>,
) -> Result<(String, i64)> {
	// without the url of the cms there is no link to make
	link_url(public_url, kind, "")?;
	let (token, expires_at) = create_link(conn, user_id, kind, created_by)?;
	Ok((link_url(public_url, kind, &token)?, expires_at))
}

/// The answer to a link that doesn't work (anymore).
pub(crate) fn gone() -> Error {
	Error::Request("This link is used or expired".into())
}

/// A reset mail at most every few minutes, the form sends no flood.
const FORGOT_EVERY_MS: i64 = 2 * MINUTE_MS;

/// The user of an email who may get a reset link: none asked for one in
/// the last minutes. Its id, email and language.
pub(crate) fn reset_target(
	conn: &Connection,
	email: &str,
) -> Result<Option<(i64, String, String)>> {
	Ok(conn
		.query_row(
			"SELECT id, email, language FROM users WHERE email = ?1
			AND NOT EXISTS (
				SELECT 1 FROM user_links WHERE user_id = users.id
				AND kind = 'reset' AND created_at > ?2)",
			params![email.trim(), now() - FORGOT_EVERY_MS],
			|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
		)
		.optional()?)
}

/// The link of a token while it works.
pub(crate) fn get_link(conn: &Connection, token: &str) -> Result<Link> {
	let row: Option<(i64, String, Option<i64>, i64, i64)> = conn
		.query_row(
			"SELECT user_id, kind, created_by, created_at, expires_at
			FROM user_links WHERE token_hash = ?1 AND expires_at > ?2",
			params![token_hash(token), now()],
			|r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
		)
		.optional()?;
	let (user_id, kind, created_by, created_at, expires_at) =
		row.ok_or_else(gone)?;
	let kind = Kind::parse(&kind).ok_or_else(gone)?;
	// an invite is for a user without a password
	if kind == Kind::Invite && !invited(conn, user_id)? {
		return Err(gone());
	}
	Ok(Link {
		user_id,
		kind,
		created_by,
		created_at,
		expires_at,
	})
}

/// Ends the invite and reset links of a user: after a new password or
/// email a link sent before doesn't set one anymore.
pub(crate) fn end_password_links(
	conn: &Connection,
	user_id: i64,
) -> Result<()> {
	conn.execute(
		"DELETE FROM user_links WHERE user_id = ?1
		AND kind IN ('invite', 'reset')",
		[user_id],
	)?;
	Ok(())
}

/// The link of a token if it is of one of the kinds, used up.
pub(crate) fn take_link(
	conn: &Connection,
	token: &str,
	kinds: &[Kind],
) -> Result<Link> {
	let link = get_link(conn, token)?;
	if !kinds.contains(&link.kind) {
		return Err(gone());
	}
	conn.execute(
		"DELETE FROM user_links WHERE token_hash = ?1",
		[token_hash(token)],
	)?;
	Ok(link)
}

/// Whether a user still has to set a password, invited by an admin.
pub(crate) fn invited(conn: &Connection, user_id: i64) -> Result<bool> {
	Ok(conn.query_row(
		"SELECT password_hash = '' FROM users WHERE id = ?1",
		[user_id],
		|r| r.get(0),
	)?)
}

/// How long a session of logging in as someone lasts; it isn't renewed.
pub(crate) const LOGIN_AS_MS: i64 = 2 * HOUR_MS;

/// A session of `user_id` for the admin `by`, see [`Kind::LoginAs`];
/// it isn't the user's login.
pub(crate) fn login_as_session(
	conn: &Connection,
	user_id: i64,
	by: i64,
) -> Result<Session> {
	super::sessions::insert_session(
		conn,
		user_id,
		LOGIN_AS_MS,
		false,
		Some(by),
		false,
	)
}

/// The full url of a link, after `serve --public-url`.
pub(crate) fn link_url(
	public_url: &str,
	kind: Kind,
	token: &str,
) -> Result<String> {
	if public_url.is_empty() {
		return Err(Error::Request(
			"links need the url of the cms: serve --public-url".into(),
		));
	}
	Ok(format!("{public_url}{}", kind.path(token)))
}

/// Whether a user's mails are German: the language they chose in the
/// studio, else German when the primary site is, else English.
pub(crate) fn german_mail(schema: &Schema, language: &str) -> bool {
	german_on(schema.primary_site(), language)
}

/// [`german_mail`] with another site than the primary one deciding
/// without a choice: the site a member's link goes to.
pub(crate) fn german_on(site: &Site, language: &str) -> bool {
	match language {
		"" => site.language.starts_with("de"),
		language => language == "de",
	}
}

/// The mail of an invite or reset link, in German or English (see
/// [`german_mail`]); `by` the admin who sent it.
pub(crate) fn link_mail(
	public_url: &str,
	kind: Kind,
	to: &str,
	url: &str,
	by: Option<&str>,
	german: bool,
) -> Mail {
	let site = public_url
		.split_once("://")
		.map_or(public_url, |(_, host)| host);
	match (kind, german) {
		(Kind::Invite, true) => {
			let who =
				by.map_or(String::new(), |b| format!("{b} lädt Sie ein. "));
			let text = format!(
				"Hallo\n\n{who}Sie haben jetzt ein Konto im Studio von \
				{site}. Wählen Sie hier Ihr Passwort, der Link ist eine \
				Woche gültig:\n\n{url}\n\n{}",
				EXPIRED_DE
			);
			Mail::new(to, &format!("Ihr Konto bei {site}"), &text)
		}
		(Kind::Invite, false) => {
			let who =
				by.map_or(String::new(), |b| format!("{b} invites you. "));
			let text = format!(
				"Hello\n\n{who}You have an account in the studio of {site} \
				now. Choose your password here, the link works for a \
				week:\n\n{url}\n\n{}",
				EXPIRED_EN
			);
			Mail::new(to, &format!("Your account at {site}"), &text)
		}
		(_, true) => {
			let text = format!(
				"Hallo\n\nJemand hat ein neues Passwort für Ihr Konto bei \
				{site} angefordert. Wählen Sie es hier, der Link ist eine \
				Stunde gültig:\n\n{url}\n\n{}\n\nWaren Sie das nicht, \
				ignorieren Sie diese E-Mail: Ihr Passwort bleibt.\n",
				EXPIRED_DE.trim_end()
			);
			Mail::new(to, &format!("Ein neues Passwort für {site}"), &text)
		}
		(_, false) => {
			let text = format!(
				"Hello\n\nSomeone asked for a new password of your account \
				at {site}. Choose one here, the link works for an \
				hour:\n\n{url}\n\n{}\n\nIf it wasn't you, ignore this \
				mail: your password stays.\n",
				EXPIRED_EN.trim_end()
			);
			Mail::new(to, &format!("A new password for {site}"), &text)
		}
	}
}

/// What to do when the link of a mail is too old.
pub(crate) const EXPIRED_DE: &str =
	"Ist der Link abgelaufen, fordern Sie einfach einen neuen an.\n";
pub(crate) const EXPIRED_EN: &str =
	"If the link has expired, just ask for a new one.\n";
