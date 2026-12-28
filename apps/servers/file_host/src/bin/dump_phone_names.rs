//! Emits every name home lists for a phone's report (`PUT /phone/running`,
//! paulgsc/some-ui#4345), by the part of it each is for, as JSON on stdout.
//!
//! ```sh
//! cargo run -q --bin dump-phone-names > phone-names.snapshot.json
//! ```
//!
//! A name home doesn't list is left out of what it keeps and only counted, so
//! nothing here fails when a phone sends a new one. paulgsc/some-ui keeps the
//! output as `phone-names.snapshot.json` and tests that every name a phone can
//! send is in it (paulgsc/server#1777). Home lists some no phone sends, so the
//! two are not equal.
//!
//! A new name is home's first; then a phone may send it, with some-ui's copy
//! written anew from this. `scripts/check_client_fixtures.py` fails a copy
//! that holds a name home doesn't list, so one can't get ahead of home; a copy
//! that lacks one of home's only keeps a phone from sending it.

use std::io::{self, Write};

fn main() -> io::Result<()> {
	let stdout = io::stdout();
	let mut out = stdout.lock();
	// `to_writer_pretty` rather than `to_string`, which `clippy.toml`
	// disallows, as `dump_routes.rs` does.
	serde_json::to_writer_pretty(&mut out, &file_host::phone_names()).map_err(io::Error::other)?;
	out.write_all(b"\n")?;
	out.flush()
}
