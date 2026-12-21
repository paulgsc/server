//! A file the routine revises in the mailbox: one family, whatever the file.
//!
//! A mailbox name holds one body for good, so the routine never rewrites a
//! file it put. It puts a revision under a new name instead: `<stem>.json` is
//! revision 1, and `<stem>-r<N>.json` is revision N, with N from 2 and no
//! leading zero. Every revision is kept, and the newest is the file's current
//! body. A Rust Rounds essay's correction (C72) and a week of Rust Rounds
//! revised to fold a focus in (RR34, paulgsc/some-ui#4056, C2564) are both
//! cases of it. paulgsc/some-ui's `apps/mailbox` takes these names (MB2).

/// The most digits a revision's number may have: a week is revised a few
/// times at most, so six is far past any real one.
const MOST_DIGITS: usize = 6;

/// The stem and revision a name gives, or `None`.
///
/// `<prefix><stem>.json` is revision 1 and `<prefix><stem>-r<N>.json`
/// revision N, from 2, with no leading zero and at most six digits, when
/// `is_stem` takes the stem. `None` for any other name.
///
/// A stem that itself holds `-r` cannot be told from a revision, so `is_stem`
/// must refuse every stem holding `-r` (an ISO week, `2026-w46`, does).
#[must_use]
pub fn parse(prefix: &str, name: &str, is_stem: impl Fn(&str) -> bool) -> Option<(String, u32)> {
	let stem = name.strip_prefix(prefix)?.strip_suffix(".json")?;
	let (stem, revision) = match stem.split_once("-r") {
		Some((stem, n)) => {
			let first = n.bytes().next()?;
			if first == b'0' || !n.bytes().all(|b| b.is_ascii_digit()) || n.len() > MOST_DIGITS {
				return None;
			}
			// Six digits or fewer always parse: a failure is no revision.
			match n.parse::<u32>() {
				Ok(n) if n >= 2 => (stem, n),
				Ok(_) | Err(_) => return None,
			}
		}
		None => (stem, 1),
	};
	is_stem(stem).then(|| (stem.to_owned(), revision))
}

/// The name revision `revision` of `<prefix><stem>` is put under: the plain
/// name for 1, `-r<N>` for any other.
#[must_use]
pub fn name(prefix: &str, stem: &str, revision: u32) -> String {
	if revision <= 1 {
		String::from(prefix) + stem + ".json"
	} else {
		String::from(prefix) + stem + "-r" + &revision.to_string() + ".json"
	}
}

#[cfg(test)]
mod tests {
	use super::{name, parse};

	fn week(stem: &str) -> bool {
		crate::week::is_week_id(stem)
	}

	#[test]
	fn a_revision_is_n_from_two_with_no_leading_zero() {
		assert_eq!(parse("p-", "p-2026-w46.json", week), Some((String::from("2026-w46"), 1)));
		assert_eq!(parse("p-", "p-2026-w46-r2.json", week), Some((String::from("2026-w46"), 2)));
		assert_eq!(parse("p-", "p-2026-w46-r999999.json", week), Some((String::from("2026-w46"), 999_999)));
		for not in [
			"p-2026-w46-r1.json",
			"p-2026-w46-r0.json",
			"p-2026-w46-r02.json",
			"p-2026-w46-r.json",
			"p-2026-w46-rx.json",
			"p-2026-w46-r2x.json",
			"p-2026-w46-r1000000.json",
			"p-2026-w46-r2.json.json",
			"p-2026-w46-r2",
			"q-2026-w46-r2.json",
			"p-2026-w54-r2.json",
		] {
			assert_eq!(parse("p-", not, week), None, "{not}");
		}
	}

	#[test]
	fn a_name_reads_back_as_its_revision() {
		assert_eq!(name("p-", "2026-w46", 1), "p-2026-w46.json");
		assert_eq!(name("p-", "2026-w46", 3), "p-2026-w46-r3.json");
		for revision in [1, 2, 10, 999_999] {
			assert_eq!(parse("p-", &name("p-", "2026-w46", revision), week), Some((String::from("2026-w46"), revision)));
		}
	}
}
