//! What each image in a release provides and requires of the others, and
//! the one rule that holds them together (RELEASE R3, #790; docs/release.md,
//! "Constraints").
//!
//! An image says it with two OCI labels its Dockerfile writes,
//! [`PROVIDES`] and [`REQUIRES`], each comma-separated `name=value` pairs. A
//! value is an epoch (an integer: a requirement of n is met by a provision
//! of at least n) or a 40-hex commit (met by the same commit only). A
//! release fits together when every image's every requirement is met by
//! another image's provision. An image without the labels requires nothing.
//!
//! CI checks a release with `scripts/check_release.py`, which reads the
//! labels from the registry; the deploy checks it again here, from the
//! pulled images, before `up` (`deploy.rs`, R4 #793). The two sides are run on the same
//! cases: `scripts/check_release.py`'s `test_the_rule_is_envctl_s` reads
//! this file's `case(…)` lines.
//!
//! The release's tree is a requirer too, never a provider (#1433): home
//! applies the images on main's tree (docs/release.md, RL11), and a compose
//! file can need more of an image than the one the release pins (release
//! 250 bound a folder its `file_host` image did not make). [`TREE`] states it,
//! and [`unmet`] holds it to the images as it holds each image's
//! `io.paulgsc.requires`.

use std::collections::BTreeMap;

/// The label an image names what it provides with.
pub(crate) const PROVIDES: &str = "io.paulgsc.provides";
/// The label an image names what it requires of the others with.
pub(crate) const REQUIRES: &str = "io.paulgsc.requires";

/// The file, in the release's tree, that states what the tree requires of
/// the release's images: one `name=value` pair a line, `#` comments. A tree
/// without it requires nothing. It is also the requirer's name in
/// [`unmet`]'s lines, so a refusal says where to look.
pub(crate) const TREE: &str = "infra/compose/requires.txt";

/// What one image provides and requires.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Constraints {
	pub(crate) provides: BTreeMap<String, String>,
	pub(crate) requires: BTreeMap<String, String>,
}

fn is_name(name: &str) -> bool {
	name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_epoch(value: &str) -> bool {
	!value.is_empty() && value.chars().all(|c| c.is_ascii_digit())
}

fn is_commit(value: &str) -> bool {
	value.len() == 40 && value.chars().all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

/// One label's `name=value` pairs. Empty text says nothing.
pub(crate) fn pairs(text: &str) -> Result<BTreeMap<String, String>, String> {
	let mut found = BTreeMap::new();
	for part in text.split(',').map(str::trim).filter(|part| !part.is_empty()) {
		let Some((name, value)) = part.split_once('=').filter(|(name, value)| is_name(name) && (is_epoch(value) || is_commit(value))) else {
			return Err(format!("`{part}` is not name=epoch or name=<40-hex commit>"));
		};
		if found.insert(name.to_owned(), value.to_owned()).is_some() {
			return Err(format!("`{name}` is given twice"));
		}
	}
	Ok(found)
}

impl Constraints {
	/// An image's constraints from its labels, as `docker image inspect`
	/// gives them.
	pub(crate) fn from_labels(labels: &BTreeMap<String, String>) -> Result<Self, String> {
		let read = |label: &str| pairs(labels.get(label).map_or("", String::as_str));
		Ok(Self {
			provides: read(PROVIDES)?,
			requires: read(REQUIRES)?,
		})
	}
}

/// What the tree requires, from [`TREE`]'s text. A malformed line is
/// refused, not skipped.
pub(crate) fn tree_requires(text: &str) -> Result<Constraints, String> {
	let lines: Vec<&str> = text
		.lines()
		.map(|line| line.split_once('#').map_or(line, |(before, _)| before).trim())
		.filter(|line| !line.is_empty())
		.collect();
	if let Some(line) = lines.iter().find(|line| line.contains(',')) {
		return Err(format!("{TREE}: `{line}` holds more than one pair; write one a line"));
	}
	Ok(Constraints {
		provides: BTreeMap::new(),
		requires: pairs(&lines.join(",")).map_err(|err| format!("{TREE}: {err}"))?,
	})
}

/// An epoch is met by one at least as high; a commit by itself. A value of
/// digits only is an epoch, whatever its length, compared as a number
/// without parsing it, so no length overflows (as python's `int` reads it).
fn meets(provided: &str, required: &str) -> bool {
	if is_epoch(required) {
		let number = |value: &str| {
			let digits = value.trim_start_matches('0');
			(digits.len(), digits.to_owned())
		};
		return is_epoch(provided) && number(provided) >= number(required);
	}
	provided == required
}

/// Each requirement no other image in the set meets, as one line, worded as
/// `scripts/check_release.py` words it.
pub(crate) fn unmet(images: &BTreeMap<String, Constraints>) -> Vec<String> {
	let mut problems = Vec::new();
	for (service, image) in images {
		for (name, required) in &image.requires {
			let offered: Vec<(&String, &String)> = images
				.iter()
				.filter(|(other, _)| *other != service)
				.filter_map(|(other, constraints)| Some((other, constraints.provides.get(name)?)))
				.collect();
			if offered.iter().any(|(_, value)| meets(value, required)) {
				continue;
			}
			if offered.is_empty() {
				problems.push(format!("{service} requires {name}={required}, which no other image in the release provides"));
			} else {
				let given: Vec<String> = offered.iter().map(|(other, value)| format!("{other} provides {name}={value}")).collect();
				problems.push(format!("{service} requires {name}={required}, but {}", given.join(", ")));
			}
		}
	}
	problems
}

#[cfg(test)]
mod tests {
	use super::*;

	fn labels(provides: &str, requires: &str) -> BTreeMap<String, String> {
		[(PROVIDES, provides), (REQUIRES, requires)]
			.map(|(label, value)| (label.to_owned(), value.to_owned()))
			.into()
	}

	/// One image providing `provides` and another requiring `requires`: the
	/// set fits together exactly when `met`. `scripts/check_release.py`
	/// reads each `case(…)` call here and runs it too, so keep its
	/// arguments string literals.
	fn case(provides: &str, requires: &str, why: &str, met: bool) {
		let images: BTreeMap<String, Constraints> = [("p", labels(provides, "")), ("r", labels("", requires))]
			.map(|(service, labels)| (service.to_owned(), Constraints::from_labels(&labels).unwrap()))
			.into();
		assert_eq!(unmet(&images).is_empty(), met, "{why}: {:?}", unmet(&images));
	}

	#[test]
	fn the_rule_check_release_shares() {
		case(
			"contract=6,render-folders=3",
			"render-folders=4",
			"render reads a newer layout than file_host writes (#790)",
			false,
		);
		case("render-folders=4", "render-folders=4", "the same epoch", true);
		case("render-folders=5", "render-folders=4", "a higher epoch", true);
		case("nats-subjects=1", "rust-runner-protocol=1", "a requirement nothing provides", false);
		case(
			"ui=d495258000000000000000000000000000000000",
			"ui=d495258000000000000000000000000000000000",
			"the same commit",
			true,
		);
		case(
			"ui=d495258000000000000000000000000000000000",
			"ui=eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
			"another commit",
			false,
		);
		case("ui=10", "ui=d495258000000000000000000000000000000000", "an epoch never meets a commit", false);
		case("", "", "nothing either way", true);
		case("x=5", "x=1000000000000000000000000000000000000000", "an epoch longer than any integer type", false);
		case("x=1000000000000000000000000000000000000000", "x=0005", "a long epoch above a padded one", true);
	}

	#[test]
	fn render_reading_a_newer_layout_than_file_host_writes_is_refused() {
		let images: BTreeMap<String, Constraints> = [("file-host", labels("contract=6,render-folders=3", "")), ("render", labels("", "render-folders=4"))]
			.map(|(service, labels)| (service.to_owned(), Constraints::from_labels(&labels).unwrap()))
			.into();
		assert_eq!(unmet(&images), vec!["render requires render-folders=4, but file-host provides render-folders=3".to_owned()]);
	}

	#[test]
	fn an_image_does_not_meet_its_own_requirement() {
		let images: BTreeMap<String, Constraints> = [("a".to_owned(), Constraints::from_labels(&labels("x=2", "x=1")).unwrap())].into();
		assert_eq!(unmet(&images), vec!["a requires x=1, which no other image in the release provides".to_owned()]);
	}

	/// Release 250 (#1433): main's tree bound a folder only a newer
	/// `file_host` made, and the release pinned one that did not. The tree's
	/// requirement names it, before anything is replaced.
	#[test]
	fn a_tree_that_needs_a_newer_file_host_than_the_release_pins_is_refused() {
		let tree = tree_requires("# a comment\n\nrender-folders=5  # conversation-renders\n").unwrap();
		let mut images: BTreeMap<String, Constraints> = [
			("file-host", labels("contract=36,render-folders=4", "nats-subjects=1")),
			("file-host-migrate", labels("contract=36,render-folders=4", "nats-subjects=1")),
			("orchestrator", labels("nats-subjects=1", "")),
		]
		.map(|(service, labels)| (service.to_owned(), Constraints::from_labels(&labels).unwrap()))
		.into();
		images.insert(TREE.to_owned(), tree);
		assert_eq!(
			unmet(&images),
			vec![format!(
				"{TREE} requires render-folders=5, but file-host provides render-folders=4, file-host-migrate provides render-folders=4"
			)]
		);
		// Release 251's file_host makes the folder: the same tree fits.
		for service in ["file-host", "file-host-migrate"] {
			images.insert(
				service.to_owned(),
				Constraints::from_labels(&labels("contract=37,render-folders=5", "nats-subjects=1")).unwrap(),
			);
		}
		assert_eq!(unmet(&images), Vec::<String>::new());
	}

	#[test]
	fn a_tree_states_one_pair_a_line_and_nothing_malformed() {
		assert_eq!(tree_requires("").unwrap(), Constraints::default());
		assert_eq!(tree_requires("# only words\n").unwrap(), Constraints::default());
		for bad in ["render-folders", "render-folders=x", "a=1\na=2", "a=1,b=2"] {
			assert!(tree_requires(bad).is_err(), "{bad}");
		}
	}

	#[test]
	fn the_tree_s_own_statement_is_well_formed() {
		let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../infra/compose/requires.txt")).unwrap();
		assert!(!tree_requires(&text).unwrap().requires.is_empty());
	}

	#[test]
	fn an_image_without_labels_requires_nothing() {
		assert_eq!(Constraints::from_labels(&BTreeMap::new()).unwrap(), Constraints::default());
	}

	#[test]
	fn a_malformed_label_is_refused_not_skipped() {
		for bad in ["render-folders", "render-folders=x", "Render=1", "a=1,a=2", "c=abc123"] {
			assert!(Constraints::from_labels(&labels("", bad)).is_err(), "{bad}");
		}
	}
}
