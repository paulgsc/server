//! What hears a note: ffmpeg decodes it to 16 kHz mono, whisper.cpp's Silero
//! VAD finds its speech, and Whisper hears that speech.
//!
//! **In-process whisper.cpp, through `whisper-rs`, rather than a sidecar.**
//! whisper.cpp builds from source with the binary (cmake, no GPU), so the
//! image carries no second program, and the bindings give what a sidecar's
//! printed line does not: the detected language's probability, and an abort
//! callback that ends a run at its deadline. ffmpeg stays a separate program,
//! because no Rust decoder covers opus in webm and AAC in mp4 together.
//!
//! **Silence never comes back as words.** Whisper hears "you" or "Thank you."
//! in silence and glyph runs in hiss (the routines met both with
//! faster-whisper, which is why theirs run `vad_filter`). Here the VAD runs
//! first and Whisper hears only the speech it found: none is
//! [`Outcome::Silent`], and Whisper is not run at all.
//!
//! **The audio touches disk once, privately.** ffmpeg cannot read an mp4
//! whose index comes last (as the phone's `m4a` does) from a pipe, so each
//! note is written to a fresh `0700` temporary directory, decoded beside it,
//! and both are removed when the attempt ends, whatever its outcome
//! (docs/identity.md invariant 23).
//!
//! **A deadline is kept to within one encoder pass.** ffmpeg is killed at
//! the deadline; whisper.cpp checks its abort callback between passes, not
//! inside one, so a run ends up to one pass late (about 9 seconds on two
//! threads). Language detection, one pass per cut, is not interruptible
//! inside a pass, so the deadline and the shutdown are checked before each
//! detection as they are before each run is heard. Against `transcribe::DEADLINE`'s ten minutes, that is
//! noise.
//!
//! **Each piece of speech is heard in its own language** (paulgsc/server#578,
//! ST23): the language is detected at each cut the VAD found that is a
//! second or longer, from that cut's own audio alone, and consecutive cuts in one language are heard as one
//! run, from that run's own audio alone (paulgsc/server#594), so a Korean
//! phrase inside an English take comes back in Hangul, and no run's words are
//! heard again in the language of the run before. Each
//! word keeps the language it was heard in, and the note's language is the
//! one heard for longest. **Except a kind said in one language**
//! (`voice_repo::verdict::expected_language`: a Rust Rounds answer, an
//! interview take, and a Studio take of a script's scene or a spoken card's
//! part; paulgsc/server#908, HEARD1; paulgsc/some-ui#3339): its speech is heard as one run
//! in that language, as a short cut misdetected would otherwise be heard as
//! words of a language nobody spoke (w46's QM-312 opened in "Portuguese").
//! Its cuts are still detected, and the language detected for longest is
//! kept as a signal of its verdict ([`Measures::detected`]).
//!
//! **What a hearing costs is bounded by its speech, never by its pauses**
//! (TR2, C897). Each detection
//! is an encoder pass over 30 seconds of mel, whatever the cut's length:
//! measured on one thread, 16 s for a two-second cut as for an eight-second
//! one, so a 69-second take of 24 cuts spent most of its 464 seconds
//! detecting (206 s with the bound below), and a take with more pauses, on
//! a slower box, ran to `transcribe::DEADLINE` and was never heard. So a hearing detects at most
//! [`most_detections`] cuts: the first, and the longest of the rest, four a
//! window of speech; a take with fewer pauses than that has every cut a
//! second or longer detected, as ST23 had it, and in one with more, a cut
//! not detected joins the run before it, as a short cut does. And each
//! detection after the first runs only while the decode keeps its share of
//! the deadline, reckoned from the dearest detection so far
//! ([`leaves_the_decode_its_time`]), so a slow or loaded box detects less
//! rather than runs out of time: on home's box, where a take of twelve cuts
//! is within the count, that is the bound that holds it.
//!
//! **Each word keeps its time, and how sure Whisper was of it**
//! (paulgsc/some-ui#2085, GWB11; paulgsc/server#577, ST22). Whisper
//! times each token it hears ([`FullParams::set_token_timestamps`]); its
//! tokens are pieces of words, so [`words`] joins them into words on the
//! space that opens each, leaving out whisper.cpp's special tokens (its
//! `[_BEG_]` and timestamps), and [`Run::in_note`] moves each time from the
//! run it was heard in to the speech the VAD cut out, and from there to the
//! note itself, so a word's time is from the note's start, where captions
//! over its audio need it.
//!
//! **An interview take is heard verbatim** (paulgsc/some-ui#2933, IW2):
//! with [`Decode::Verbatim`], each English run's decode starts from
//! [`super::verbatim::PROMPT`], so its fillers come back as words. Its first
//! window reads the prompt; later windows read what was heard before them, as
//! every note's do, with what is left of the prompt until that pushes it out.
//! **A known limit:** a window whisper.cpp decodes again at a high temperature
//! (a fallback on a hard stretch) reads no prompt, and every window after it
//! in that run reads only what was heard from it on, so the prompt is gone
//! for the rest of the run; so it is for a run's last five seconds. A long,
//! noisy answer is heard verbatim at its start more surely than at its end.
//! whisper.cpp's `carry_initial_prompt` would keep the prompt in every window,
//! a change for a later prompt (`verbatim-2`) once real takes are checked
//! (IW6).
//! The prompt is tokenized once, at load. Every other note is
//! [`Decode::Plain`], decoded exactly as before.
//!
//! **Nothing heard is logged.** whisper.cpp's own log goes nowhere
//! (`whisper_rs::install_logging_hooks` with no log backend), ffmpeg's output
//! is discarded, and this module returns an outcome, never a message. An
//! attempt the engine or the box failed is counted where it fails, once an
//! attempt, and says which step ([`engine_failed`], [`Decoded::Host`];
//! paulgsc/server#1184), never what was said.

use crate::failure::{Failure, Step};
use std::ffi::{c_void, OsStr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use voice_repo::transcript::{Outcome, Word};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperVadContext, WhisperVadContextParams, WhisperVadParams};

/// Whisper hears 16 kHz mono.
pub(crate) const SAMPLE_RATE: usize = 16_000;

/// The longest note the worker hears: ten minutes.
///
/// That is well past the phone's one-minute takes and the four minutes
/// `voice_repo::NOTE_CEILING` holds at its bitrate. Longer is
/// [`Outcome::TooLong`], so a note encoded at a tiny bitrate cannot decode to
/// hours of samples.
pub(crate) const MAX_SECONDS: usize = 600;

/// [`MAX_SECONDS`] and one more, as ffmpeg's `-t` takes it: a note decodes
/// that far at most, so one longer reads as too long without decoding all of
/// it.
const DECODE_SECONDS: &str = "601";

/// The program that decodes, found on `PATH` (the image installs it).
const FFMPEG: &str = "ffmpeg";

/// How often a running decode is checked against its deadline.
const DECODE_POLL: Duration = Duration::from_millis(20);

/// The most tokens [`super::verbatim::PROMPT`] may take: whisper.cpp keeps
/// half its 448-token text context for a prompt, its `<|prev|>` marker
/// included, and cuts a longer one from the front, which would drop the
/// prompt's opening fillers.
const PROMPT_TOKENS: usize = 223;

/// What fetches the models, as `TRANSCRIBE_ENABLED`'s help says it.
const FETCH: &str = "nix develop .#whisper -c whisper fetch";

/// How a note was heard, how long its audio is when it decoded, and what
/// the transcriber's own signals said of its speech when it found some.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Heard {
	pub outcome: Outcome,
	pub duration_ms: Option<i64>,
	/// What `super::verdict` judges a heard note on (HEARD1); none when no
	/// speech was found, or the audio did not decode.
	pub measures: Option<Measures>,
	/// How much work hearing it took, whatever its outcome (TR3).
	pub work: Work,
}

impl Heard {
	const fn without_audio(outcome: Outcome) -> Self {
		Self {
			outcome,
			duration_ms: None,
			measures: None,
			work: Work::none(),
		}
	}
}

/// How much work a hearing took (TR3, C898): what its log line says beside
/// how long it took, so a slow hearing tells which part was slow. Counts and
/// a length only, never what was said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Work {
	/// How long the speech the VAD found is, once Whisper is run on it.
	pub speech_ms: Option<i64>,
	/// Language detections asked for: an encoder pass each, unless the cut's
	/// mel could not be made.
	pub detections: usize,
	/// Runs decoded, each in its own language: an encoder pass a window each,
	/// and its decode.
	pub runs: usize,
}

impl Work {
	/// No work counted: the audio did not decode, or the VAD found no speech
	/// or could not run, so no detection or run was made.
	#[must_use]
	pub(crate) const fn none() -> Self {
		Self {
			speech_ms: None,
			detections: 0,
			runs: 0,
		}
	}
}

/// What the transcriber said of a note's speech beside its words
/// (paulgsc/server#908, HEARD1): its own signals, never what was said.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Measures {
	/// Each segment Whisper decoded, in the order heard.
	pub segments: Vec<Segment>,
	/// How long the speech the VAD found is.
	pub speech_ms: i64,
	/// That speech's loudest sample and its RMS, in dB below full scale
	/// (`f64::NEG_INFINITY` for digital silence).
	pub peak_dbfs: f64,
	pub rms_dbfs: f64,
	/// The language detected for longest, and its probability: the note's,
	/// as [`main_language`] gives it, whatever each run was decoded in.
	pub detected: Option<(String, f64)>,
}

/// One segment Whisper decoded, as its signals read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Segment {
	/// How long it is, as whisper.cpp timed it.
	pub ms: i64,
	/// The mean of its text tokens' log-probabilities: Whisper's
	/// `avg_logprob`.
	pub avg_logprob: f64,
	/// Its text's length over that text's zlib length: Whisper's
	/// `compression_ratio`. 0 for no text.
	pub compression_ratio: f64,
	/// whisper.cpp's probability that it held no speech.
	pub no_speech_prob: f64,
}

impl Measures {
	/// The measures of `speech`, with what Whisper said of each segment.
	fn of(speech: &[f32], segments: Vec<Segment>, detected: Option<(String, f64)>) -> Self {
		let (peak_dbfs, rms_dbfs) = loudness(speech);
		Self {
			segments,
			speech_ms: i64::try_from(speech.len() * 1000 / SAMPLE_RATE).unwrap_or(i64::MAX),
			peak_dbfs,
			rms_dbfs,
			detected,
		}
	}
}

/// `samples`' loudest sample and RMS, in dB below full scale: quiet audio is
/// what a garbled take most often is, so a verdict keeps how loud it was.
fn loudness(samples: &[f32]) -> (f64, f64) {
	let peak = samples.iter().map(|sample| f64::from(sample.abs())).fold(0.0, f64::max);
	let energy: f64 = samples.iter().map(|sample| f64::from(*sample) * f64::from(*sample)).sum();
	#[allow(clippy::cast_precision_loss)] // ten minutes of samples, far below 2^52
	let rms = if samples.is_empty() { 0.0 } else { (energy / samples.len() as f64).sqrt() };
	let dbfs = |amplitude: f64| if amplitude > 0.0 { 20.0 * amplitude.log10() } else { f64::NEG_INFINITY };
	(dbfs(peak), dbfs(rms))
}

/// `text`'s length over its zlib-compressed length, as Whisper measures how
/// repetitive a segment is: a decoding loop compresses well.
fn compression_ratio(text: &str) -> f64 {
	use std::io::Write as _;
	if text.is_empty() {
		return 0.0;
	}
	let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
	let compressed = encoder.write_all(text.as_bytes()).and_then(|()| encoder.finish());
	#[allow(clippy::cast_precision_loss)] // a segment's bytes
	compressed.map_or(0.0, |compressed| text.len() as f64 / compressed.len().max(1) as f64)
}

/// The mean log-probability of `tokens`' text tokens: Whisper's
/// `avg_logprob` for a segment. 0 for a segment of special tokens only.
fn avg_logprob(tokens: &[Token]) -> f64 {
	let said: Vec<f64> = tokens
		.iter()
		.filter(|token| !token.special)
		.map(|token| f64::from(token.plog))
		.filter(|plog| plog.is_finite())
		.collect();
	#[allow(clippy::cast_precision_loss)] // a segment's tokens
	let mean = if said.is_empty() { 0.0 } else { said.iter().sum::<f64>() / said.len() as f64 };
	mean
}

/// How a note's speech is decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decode {
	/// As every note always was.
	Plain,
	/// With [`super::verbatim::PROMPT`] before each English run, so fillers
	/// are kept: an interview take's.
	Verbatim,
}

impl Decode {
	/// Whether a run heard in `language` reads the prompt: a verbatim decode's
	/// English runs only, since the prompt is English
	/// ([`super::verbatim::LANGUAGE`]).
	#[must_use]
	pub(crate) fn prompts(self, language: &str) -> bool {
		self == Self::Verbatim && language == super::verbatim::LANGUAGE
	}
}

/// The server is shutting down: the attempt is abandoned, and nothing about
/// it is kept, since it says nothing about the note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cancelled;

/// Something that hears notes. [`Whisper`] in the server; a fake in tests.
pub(crate) trait Hear: Send + Sync + 'static {
	/// The model file it hears with (`ggml-small-q5_1.bin`).
	fn model(&self) -> &str;

	/// What runs it (`whisper.cpp 1.8.3`).
	fn engine(&self) -> &str;

	/// Hears `audio`, a note's bytes as the phone sent them, decoded as
	/// `decode` says, by `deadline`. Blocking: call it off the async runtime.
	///
	/// With a `language` (the one the note's kind is said in,
	/// `voice_repo::verdict::expected_language`), every piece of speech is
	/// decoded in it, whatever is detected; the detection is still made, and
	/// kept as a signal ([`Measures::detected`], HEARD1).
	///
	/// # Errors
	/// [`Cancelled`] once `cancel` fires.
	fn hear(&self, audio: &[u8], decoding: Decode, language: Option<&str>, deadline: Instant, cancel: &CancellationToken) -> Result<Heard, Cancelled>;
}

/// whisper.cpp with a loaded model, and the VAD model it finds speech with.
pub struct Whisper {
	context: WhisperContext,
	vad_model: String,
	model: String,
	engine: String,
	threads: usize,
	/// [`super::verbatim::PROMPT`], as the model's tokens.
	verbatim: Vec<whisper_rs::WhisperTokenId>,
}

impl Whisper {
	/// Loads `model` and checks that `vad_model` loads and ffmpeg runs, so a
	/// deployment that cannot hear fails at startup rather than at its first
	/// note. Errors name the variable, never its value.
	///
	/// # Errors
	/// A model or VAD model that is not there, is not a file or cannot be
	/// looked at, a model that does not load or
	/// is English-only, a VAD model that does not load, a path that is not
	/// UTF-8, no ffmpeg, no threads, or a verbatim prompt the model cannot
	/// tokenize.
	pub fn load(model: &Path, vad_model: &Path, threads: usize) -> anyhow::Result<Self> {
		whisper_rs::install_logging_hooks();
		anyhow::ensure!(threads > 0, "the thread count must be at least 1");
		let Some(model_path) = model.to_str() else {
			anyhow::bail!("transcribe::MODEL is not a UTF-8 path");
		};
		let Some(vad_path) = vad_model.to_str() else {
			anyhow::bail!("transcribe::VAD_MODEL is not a UTF-8 path");
		};
		// Both, before either loads: whisper.cpp refuses a missing file as it
		// does a corrupt one, and a box that never fetched the models should
		// hear how to get them (#476).
		model_file(model, "transcribe::MODEL")?;
		model_file(vad_model, "transcribe::VAD_MODEL")?;
		let mut parameters = WhisperContextParameters::default();
		parameters.use_gpu(false);
		let context = WhisperContext::new_with_params(model_path, parameters).map_err(|_| anyhow::anyhow!("transcribe::MODEL does not load as a whisper.cpp model"))?;
		// The notes mix Korean into English, and an `.en` model garbles it.
		anyhow::ensure!(context.is_multilingual(), "transcribe::MODEL is an English-only model; it must be multilingual (no `.en`)");
		// Room for one token per byte, which no tokenization exceeds: whisper-rs
		// takes only -1 for an error, and would read whisper.cpp's "needs n
		// tokens" (-n) as a length. The limit is checked after.
		let verbatim = context
			.tokenize(super::verbatim::PROMPT, super::verbatim::PROMPT.len() + 1)
			.map_err(|_| anyhow::anyhow!("transcribe::verbatim::PROMPT does not tokenize in transcribe::MODEL's vocabulary"))?;
		anyhow::ensure!(
			verbatim.len() <= PROMPT_TOKENS,
			"transcribe::verbatim::PROMPT is longer than whisper.cpp keeps of a prompt ({PROMPT_TOKENS} tokens)"
		);
		WhisperVadContext::new(vad_path, vad_context(threads)?).map_err(|_| anyhow::anyhow!("transcribe::VAD_MODEL does not load as a whisper.cpp VAD model"))?;
		let ffmpeg = Command::new(FFMPEG)
			.arg("-version")
			.stdin(Stdio::null())
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status();
		anyhow::ensure!(ffmpeg.is_ok_and(|status| status.success()), "ffmpeg is not on PATH; the transcriber decodes with it");
		Ok(Self {
			context,
			vad_model: vad_path.to_owned(),
			model: model.file_name().and_then(OsStr::to_str).unwrap_or(model_path).to_owned(),
			engine: String::from("whisper.cpp ") + whisper_rs::get_whisper_version(),
			threads,
			verbatim,
		})
	}

	/// The speech in `pcm`, as the VAD finds it, run end to end, and where
	/// each piece of it was cut from; empty when it finds none.
	fn speech(&self, pcm: &[f32]) -> Option<(Vec<f32>, Vec<Cut>)> {
		let mut vad = WhisperVadContext::new(&self.vad_model, vad_context(self.threads).ok()?).ok()?;
		let segments = vad.segments_from_samples(WhisperVadParams::new(), pcm).ok()?;
		let mut speech = Vec::new();
		let mut cuts = Vec::new();
		for segment in segments {
			// Centiseconds to samples.
			let at = |centiseconds: f32| sample_at(centiseconds, pcm.len());
			let (start, end) = (at(segment.start), at(segment.end));
			if start < end {
				cuts.push(Cut {
					speech_at: speech.len(),
					note_at: start,
					len: end - start,
				});
				speech.extend_from_slice(&pcm[start..end]);
			}
		}
		Some((speech, cuts))
	}

	/// Which language each piece of `speech`, cut from the note at `cuts`, is
	/// heard in, detected with `state` by `deadline`, counting its detections
	/// in `work` ([`plan_runs`]).
	fn plan(&self, state: &mut whisper_rs::WhisperState, speech: &[f32], cuts: &[Cut], deadline: Instant, cancel: &CancellationToken, work: &mut Work) -> Planned {
		// The language per piece of speech the VAD found (ST23): detected at
		// each cut a second or longer, from a mel of that cut alone, with its
		// probability, which `full` does not report; a shorter cut joins the
		// run before it. Each detection costs an encoder pass, about 40% of a
		// 20-second note's time on two threads, so a note of many short cuts
		// pays for the long ones only.
		//
		// The mel is the cut's own, not the whole speech's: the encoder reads
		// the 30 seconds of mel from the offset it is given, and whisper.cpp
		// clamps a mel against its loudest frame, so a mel of the whole speech
		// would let the cuts after this one decide its language. `full` makes
		// each run's own mel before it hears that run.
		let dearest = std::cell::Cell::new(Duration::ZERO);
		let detect = |cut: &[f32]| -> Option<(String, f64)> {
			let started = Instant::now();
			work.detections += 1;
			let mut pcm = cut[..cut.len().min(DETECT_WINDOW)].to_vec();
			pcm.resize(pcm.len().max(DETECT_PAD), 0.0);
			let detected = state.pcm_to_mel(&pcm, self.threads).ok().and_then(|()| {
				let (id, probabilities) = state.lang_detect(0, self.threads).ok()?;
				let language = whisper_rs::get_lang_str(id)?;
				let probability = usize::try_from(id).ok().and_then(|id| probabilities.get(id).copied())?;
				Some((language.to_owned(), f64::from(probability)))
			});
			dearest.set(dearest.get().max(started.elapsed()));
			detected
		};
		let afford = |runs: usize| leaves_the_decode_its_time(Instant::now(), deadline, dearest.get(), speech.len(), runs);
		plan_runs(speech, cuts, deadline, cancel, detect, afford)
	}

	/// What Whisper hears in `speech`, cut from the note at `cuts`, by
	/// `deadline`.
	///
	/// Each segment's signals go to `segments`, and the language detected
	/// for longest to `detected`, as they are heard (HEARD1), and how much
	/// work it took to `work` (TR3).
	#[allow(clippy::too_many_arguments)] // the speech, how to hear it, and where its signals go
	fn transcribe(
		&self,
		speech: &[f32],
		cuts: &[Cut],
		(decoding, language): (Decode, Option<&str>),
		deadline: Instant,
		cancel: &CancellationToken,
		segments: &mut Vec<Segment>,
		detected: &mut Option<(String, f64)>,
		work: &mut Work,
	) -> Result<Outcome, Cancelled> {
		let failed = |cancel: &CancellationToken, step| stopped(deadline, cancel).unwrap_or_else(|| Ok(engine_failed(step)));
		let Ok(threads) = i32::try_from(self.threads) else {
			return Ok(engine_failed("the thread count does not fit"));
		};
		let Ok(mut state) = self.context.create_state() else {
			return failed(cancel, "whisper.cpp made no state");
		};
		let runs = match self.plan(&mut state, speech, cuts, deadline, cancel, work) {
			Planned::Runs(runs) => runs,
			Planned::Undetected => return failed(cancel, "the first cut's language was not detected"),
			Planned::Stopped(stopped) => return stopped,
		};
		*detected = Some(main_language(&runs));
		// A kind said in one language is decoded in it alone (HEARD1): a short
		// cut detected as another (w46's QM-312, heard as Portuguese) is not
		// heard as words of a language nobody spoke.
		let runs = match language {
			Some(language) => held_to(&runs, language),
			None => runs,
		};
		work.runs = runs.len();
		let mut text = String::new();
		let mut heard = Vec::new();
		let special = self.context.token_eot();
		// Each run of one language is heard on its own, in that language, from
		// its own samples alone ([`Run::samples`]): they are `full`'s whole
		// window, so its mel is made of the run's audio only (never of the whole
		// speech once per run) and it encodes no more passes than the run needs.
		for run in &runs {
			if let Some(stopped) = stopped(deadline, cancel) {
				return stopped;
			}
			let Some(samples) = run.samples(speech) else {
				return Ok(engine_failed("a run is outside the speech"));
			};
			let mut params = FullParams::new(SamplingStrategy::BeamSearch { beam_size: 5, patience: -1.0 });
			params.set_n_threads(threads);
			params.set_language(Some(&run.language));
			params.set_print_special(false);
			params.set_print_progress(false);
			params.set_print_realtime(false);
			params.set_print_timestamps(false);
			// Non-speech tokens (music notes, bracketed sounds) are never text, as
			// faster-whisper's defaults have it; without this, a note's last words
			// drift into stock phrases.
			params.set_suppress_nst(true);
			// A time for each token, which [`words`] gathers into words. It times
			// what was decoded and changes none of it.
			params.set_token_timestamps(true);
			// An interview take's English runs read the verbatim prompt first,
			// so their fillers are kept (IW2); its tokens are what whisper.cpp
			// makes of an `initial_prompt`, made once at load.
			if decoding.prompts(&run.language) {
				params.set_tokens(&self.verbatim);
			}
			let watch = Watch { deadline, cancel };
			// SAFETY: `should_abort` reads its data as a `Watch`, and `watch` lives
			// on this stack, unmoved, until `full` below returns; `full` is the one
			// call that runs the callback, and it consumes `params`.
			unsafe {
				params.set_abort_callback(Some(should_abort));
				params.set_abort_callback_user_data(std::ptr::from_ref(&watch).cast_mut().cast());
			}
			if state.full(params, samples).is_err() {
				return failed(cancel, "a run did not decode");
			}
			for segment in state.as_iter() {
				let Ok(said) = segment.to_str_lossy() else {
					return Ok(engine_failed("a segment's text does not read"));
				};
				let said = said.trim();
				if !said.is_empty() {
					if !text.is_empty() {
						text.push(' ');
					}
					text.push_str(said);
				}
				let Some(tokens) = tokens_of(&segment, special) else {
					return Ok(engine_failed("a segment's tokens do not read"));
				};
				segments.push(Segment {
					ms: segment.end_timestamp().saturating_sub(segment.start_timestamp()).saturating_mul(10),
					avg_logprob: avg_logprob(&tokens),
					compression_ratio: compression_ratio(said),
					no_speech_prob: f64::from(segment.no_speech_probability()),
				});
				// Timed from the run's first sample, so moved by the run's place in
				// the speech, then to the note. A heard note always has cuts: one
				// with no speech is silent before Whisper runs (`hear`), so no word
				// is dropped here.
				heard.extend(words(&tokens).into_iter().filter_map(|said| {
					let (start_ms, end_ms) = run.in_note(cuts, said.start_ms, said.end_ms)?;
					Some(Word {
						text: said.text,
						start_ms,
						end_ms,
						p: Some(said.p),
						language: Some(run.language.clone()),
					})
				}));
			}
		}
		if text.is_empty() {
			return Ok(Outcome::Silent);
		}
		let (language, language_p) = main_language(&runs);
		Ok(Outcome::Heard {
			language,
			language_p,
			text,
			words: heard,
		})
	}
}

impl Hear for Whisper {
	fn model(&self) -> &str {
		&self.model
	}

	fn engine(&self) -> &str {
		&self.engine
	}

	fn hear(&self, audio: &[u8], decoding: Decode, language: Option<&str>, deadline: Instant, cancel: &CancellationToken) -> Result<Heard, Cancelled> {
		let pcm = match decode(audio, deadline, cancel)?.pcm() {
			Ok(pcm) => pcm,
			Err(outcome) => return Ok(Heard::without_audio(outcome)),
		};
		let duration_ms = i64::try_from(pcm.len() * 1000 / SAMPLE_RATE).ok();
		let heard = |outcome| Heard {
			outcome,
			duration_ms,
			measures: None,
			work: Work::none(),
		};
		let Some((speech, cuts)) = self.speech(&pcm) else {
			return Ok(heard(engine_failed("the VAD failed")));
		};
		if speech.is_empty() {
			return Ok(heard(Outcome::Silent));
		}
		if cancel.is_cancelled() {
			return Err(Cancelled);
		}
		if Instant::now() >= deadline {
			return Ok(heard(Outcome::Deadline));
		}
		let (mut segments, mut detected) = (Vec::new(), None);
		let mut work = Work {
			speech_ms: i64::try_from(speech.len() * 1000 / SAMPLE_RATE).ok(),
			..Work::none()
		};
		let outcome = self.transcribe(&speech, &cuts, (decoding, language), deadline, cancel, &mut segments, &mut detected, &mut work)?;
		let measures = matches!(outcome, Outcome::Heard { .. }).then(|| Measures::of(&speech, segments, detected));
		Ok(Heard { measures, work, ..heard(outcome) })
	}
}

/// A segment's tokens as whisper.cpp gives them, with `special` the first
/// id it keeps out of its text; None when one of them does not read.
fn tokens_of(segment: &whisper_rs::WhisperSegment<'_>, special: whisper_rs::WhisperTokenId) -> Option<Vec<Token>> {
	let mut tokens = Vec::new();
	for n in 0..segment.n_tokens() {
		let token = segment.get_token(n)?;
		let bytes = token.to_bytes().ok()?;
		let data = token.token_data();
		tokens.push(Token {
			bytes: bytes.to_vec(),
			// whisper.cpp's own test for what its text leaves out: every
			// special token's id is at or past end-of-text.
			special: token.token_id() >= special,
			p: data.p,
			plog: data.plog,
			start_cs: data.t0,
			end_cs: data.t1,
		});
	}
	Some(tokens)
}

/// One token Whisper heard, as whisper.cpp gives it: a piece of a word (or a
/// special token), timed in centiseconds from the first sample `full` was
/// handed, its run's.
#[derive(Debug, Clone, PartialEq)]
struct Token {
	/// Its text's bytes. A piece of a Korean syllable can be a token of its
	/// own, so these are joined before they are read as UTF-8.
	bytes: Vec<u8>,
	/// One of whisper.cpp's own (`[_BEG_]`, a timestamp, end-of-text): never
	/// part of what was said.
	special: bool,
	/// Whisper's probability for this token, 0 to 1.
	p: f32,
	/// Its log-probability, as whisper.cpp gives it.
	plog: f32,
	start_cs: i64,
	end_cs: i64,
}

/// A word Whisper heard, timed in milliseconds from its run's first sample.
#[derive(Debug, Clone, PartialEq)]
struct Spoken {
	text: String,
	start_ms: i64,
	end_ms: i64,
	/// How sure Whisper was of the word, as its tokens reported it
	/// (`voice_repo::transcript::Word::p` says what is kept).
	p: f64,
}

/// One segment's `tokens` as words: a token whose text opens with a space
/// begins a word, and any other joins the word before it (`par` `ticle`,
/// and the `,` after it). Special tokens are left out, and so is a word with
/// no text once trimmed. A word runs from its first token's start to its last
/// token's end, as Whisper timed them, and is as sure as its least sure
/// token (a token with no probability is left out of that).
fn words(tokens: &[Token]) -> Vec<Spoken> {
	let mut words = Vec::new();
	let mut word: Option<(Vec<u8>, i64, i64, f32)> = None;
	let mut close = |word: Option<(Vec<u8>, i64, i64, f32)>| {
		let Some((bytes, from_cs, to_cs, p)) = word else { return };
		let text = String::from_utf8_lossy(&bytes).trim().to_owned();
		if !text.is_empty() {
			words.push(Spoken {
				text,
				start_ms: from_cs.saturating_mul(10),
				end_ms: to_cs.saturating_mul(10),
				p: f64::from(p),
			});
		}
	};
	for token in tokens.iter().filter(|token| !token.special) {
		match &mut word {
			Some((bytes, _, end_cs, surest)) if !token.bytes.starts_with(b" ") => {
				bytes.extend_from_slice(&token.bytes);
				*end_cs = token.end_cs;
				// `min` passes over a NaN on either side.
				*surest = surest.min(token.p);
			}
			_ => close(word.replace((token.bytes.clone(), token.start_cs, token.end_cs, token.p))),
		}
	}
	close(word);
	words
}

/// A run of the speech heard in one language (ST23): consecutive cuts
/// detected as, or joining, `language`, `len` samples from `at` in the
/// speech.
#[derive(Debug, Clone, PartialEq)]
struct Run {
	language: String,
	/// The surest detection among its cuts, 0 to 1.
	p: f64,
	at: usize,
	len: usize,
}

impl Run {
	/// The samples `full` hears this run from: its own and no others
	/// (paulgsc/server#594). whisper.cpp makes its mel of every sample it is
	/// handed and encodes 30 seconds of it from each `seek`, and its
	/// `duration_ms` only ends the decoding, so handed the whole speech, a
	/// run ending inside a window would hear the next run's words in its own
	/// language. `None` only for a run past the speech's end, which
	/// [`plan_runs`] never makes.
	fn samples<'a>(&self, speech: &'a [f32]) -> Option<&'a [f32]> {
		speech.get(self.at..self.at.checked_add(self.len)?)
	}

	/// A word from `start_ms` to `end_ms` into this run's own samples, as
	/// whisper.cpp times what it hears (every segment's and token's time is
	/// from the first sample `full` was handed), as milliseconds into the
	/// note `cuts` were cut from: the run's place in the speech is added back
	/// in samples, then [`Cut::in_note`] moves it to the note.
	fn in_note(&self, cuts: &[Cut], start_ms: i64, end_ms: i64) -> Option<(i64, i64)> {
		Cut::in_note(cuts, self.at, start_ms, end_ms)
	}
}

/// A cut shorter than this is too short to tell a language from: it joins
/// the run before it.
const DETECT_MIN_MS: usize = 1_000;

/// The most of a cut a detection hears: the 30 seconds whisper.cpp's encoder
/// reads in one pass.
const DETECT_WINDOW: usize = 30 * SAMPLE_RATE;

/// The least a detection is handed: a shorter cut is padded with silence to
/// one second, as whisper.cpp pads all audio after its end. whisper.cpp's mel
/// reflects the 200 samples after the first, so it must be handed more.
const DETECT_PAD: usize = SAMPLE_RATE;

/// Whether an attempt stops before its next pass, and what it then says: the
/// server is shutting down, or the attempt's deadline has passed.
fn stopped(deadline: Instant, cancel: &CancellationToken) -> Option<Result<Outcome, Cancelled>> {
	if cancel.is_cancelled() {
		Some(Err(Cancelled))
	} else if Instant::now() >= deadline {
		Some(Ok(Outcome::Deadline))
	} else {
		None
	}
}

/// What [`plan_runs`] made of a note's cuts.
#[derive(Debug, Clone, PartialEq)]
enum Planned {
	/// The runs to hear, never empty.
	Runs(Vec<Run>),
	/// No cuts, or the first cut's language could not be told.
	Undetected,
	/// The attempt stopped between detections, as [`stopped`] says.
	Stopped(Result<Outcome, Cancelled>),
}

/// Which language each cut of `speech` is heard in: `detect(samples)` says
/// the language of one cut's own samples, and nothing past its end, and how
/// sure, asked for the first cut and every cut at least [`DETECT_MIN_MS`]
/// long that [`detected_cuts`] picks; a shorter cut, one not picked, or one
/// whose detection fails, joins the run before it, and consecutive cuts in
/// one language are one run. Each detection is an encoder pass, so the
/// deadline and `cancel` are checked before each, as the runs are before
/// each is heard, and every detection after the first is asked of
/// `afford(runs)`, with the runs planned so far: once it says no, no other
/// cut is detected, and the rest of the speech joins the run before it
/// (TR2, C897).
fn plan_runs(
	speech: &[f32],
	cuts: &[Cut],
	deadline: Instant,
	cancel: &CancellationToken,
	mut detect: impl FnMut(&[f32]) -> Option<(String, f64)>,
	mut afford: impl FnMut(usize) -> bool,
) -> Planned {
	let picked = detected_cuts(cuts, speech.len());
	let mut runs: Vec<Run> = Vec::new();
	let mut affordable = true;
	for (n, cut) in cuts.iter().enumerate() {
		affordable = affordable && (runs.is_empty() || !picked[n] || afford(runs.len()));
		let detected = if runs.is_empty() || (picked[n] && affordable) {
			if let Some(stopped) = stopped(deadline, cancel) {
				return Planned::Stopped(stopped);
			}
			speech.get(cut.speech_at..cut.speech_at + cut.len).and_then(&mut detect)
		} else {
			None
		};
		let end = cut.speech_at + cut.len;
		match (runs.last_mut(), detected) {
			(None, None) => return Planned::Undetected,
			(Some(last), Some((language, p))) if last.language == language => {
				last.p = last.p.max(p);
				last.len = end - last.at;
			}
			(Some(last), None) => last.len = end - last.at,
			(_, Some((language, p))) => runs.push(Run {
				language,
				p,
				at: cut.speech_at,
				len: cut.len,
			}),
		}
	}
	if runs.is_empty() {
		Planned::Undetected
	} else {
		Planned::Runs(runs)
	}
}

/// How many encoder windows `speech_len` samples of speech fill: what the
/// decode pays for it at least, one encoder pass a window.
const fn windows(speech_len: usize) -> usize {
	let windows = speech_len.div_ceil(DETECT_WINDOW);
	if windows == 0 {
		1
	} else {
		windows
	}
}

/// The most detections one hearing makes, a window of speech.
const DETECTS_PER_WINDOW: usize = 4;

/// The most detections a hearing of `speech_len` samples makes: the first
/// cut's, and [`DETECTS_PER_WINDOW`] a window (TR2, C897).
const fn most_detections(speech_len: usize) -> usize {
	1 + DETECTS_PER_WINDOW * windows(speech_len)
}

/// Which of `cuts` [`plan_runs`] may detect, by index (TR2, C897): the
/// first always, and of those at least [`DETECT_MIN_MS`] long, the longest,
/// as many as [`most_detections`] leaves, the earlier first between two of
/// a length. A take with fewer pauses than that has every such cut detected,
/// as ST23 had it; a take with more has its longest pieces of speech told,
/// and each other cut joins the run before it, as a short cut does.
fn detected_cuts(cuts: &[Cut], speech_len: usize) -> Vec<bool> {
	let mut picked = vec![false; cuts.len()];
	let Some(first) = picked.first_mut() else { return picked };
	*first = true;
	let mut long: Vec<(usize, usize)> = cuts
		.iter()
		.enumerate()
		.skip(1)
		.filter(|(_, cut)| cut.len * 1000 / SAMPLE_RATE >= DETECT_MIN_MS)
		.map(|(n, cut)| (n, cut.len))
		.collect();
	long.sort_by(|(a, a_len), (b, b_len)| b_len.cmp(a_len).then(a.cmp(b)));
	for (n, _) in long.into_iter().take(most_detections(speech_len) - 1) {
		picked[n] = true;
	}
	picked
}

/// What the decode of a window may take, in encoder passes, held back from
/// detection: a window decodes in about two and a half of its encoder's
/// passes on one thread (measured for TR2), and whisper.cpp's fallback at a
/// higher temperature decodes a hard window again.
const DECODE_PASSES_PER_WINDOW: u32 = 4;

/// Whether one more detection, costing `pass` as the dearest so far did,
/// still leaves the decode of `speech_len` samples its share before
/// `deadline`, with `runs` planned so far (TR2, C897):
/// [`DECODE_PASSES_PER_WINDOW`] passes for each window, and a pass for each
/// run past the first, which opens a window of its own, the run this
/// detection may start included.
fn leaves_the_decode_its_time(now: Instant, deadline: Instant, pass: Duration, speech_len: usize, runs: usize) -> bool {
	let windows = u32::try_from(windows(speech_len)).unwrap_or(u32::MAX);
	let extra_runs = u32::try_from(runs).unwrap_or(u32::MAX);
	let reserve = pass.saturating_mul(DECODE_PASSES_PER_WINDOW.saturating_mul(windows).saturating_add(extra_runs).saturating_add(1));
	now.checked_add(reserve).is_some_and(|after| after <= deadline)
}

/// `runs` as one run heard in `language` (HEARD1): every cut of the speech,
/// end to end, as [`plan_runs`] lays them, with the surest detection of
/// `language` among them, or 0 where none detected it. `runs` is never
/// empty.
fn held_to(runs: &[Run], language: &str) -> Vec<Run> {
	let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
		return Vec::new();
	};
	let p = runs.iter().filter(|run| run.language == language).map(|run| run.p).fold(0.0, f64::max);
	vec![Run {
		language: language.to_owned(),
		p,
		at: first.at,
		len: last.at + last.len - first.at,
	}]
}

/// The note's language: the one heard for longest, with the surest of its
/// detections. `runs` is never empty.
fn main_language(runs: &[Run]) -> (String, f64) {
	let mut heard: Vec<(String, usize, f64)> = Vec::new();
	for run in runs {
		match heard.iter_mut().find(|(language, _, _)| *language == run.language) {
			Some((_, duration, p)) => {
				*duration += run.len;
				*p = p.max(run.p);
			}
			None => heard.push((run.language.clone(), run.len, run.p)),
		}
	}
	heard
		.into_iter()
		.max_by_key(|(_, duration, _)| *duration)
		.map_or_else(|| (String::from("en"), 0.0), |(language, _, p)| (language, p))
}

/// A piece of speech the VAD found: `len` samples from `note_at` in the
/// note, heard from `speech_at` in the speech Whisper heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cut {
	speech_at: usize,
	note_at: usize,
	len: usize,
}

impl Cut {
	/// A word from `start_ms` to `end_ms` after sample `from` of the speech
	/// Whisper heard (where the run it was heard in starts), as milliseconds
	/// into the note `cuts` were cut from. The word is held within the cut
	/// its start falls in (a start where two cuts meet is the later one's),
	/// so it never runs before `from`, ends before it began, or stretches
	/// over the silence after its cut. `None` only with no cuts, since the
	/// first cut starts the speech.
	fn in_note(cuts: &[Self], from: usize, start_ms: i64, end_ms: i64) -> Option<(i64, i64)> {
		let per_ms = SAMPLE_RATE / 1000;
		let sample = |ms: i64| from.saturating_add(usize::try_from(ms).unwrap_or(0).saturating_mul(per_ms));
		let (start, end) = (sample(start_ms), sample(end_ms));
		let cut = cuts.iter().rev().find(|cut| cut.speech_at <= start)?;
		let start_in = (start - cut.speech_at).min(cut.len);
		let end_in = end.saturating_sub(cut.speech_at).clamp(start_in, cut.len);
		let ms = |into: usize| i64::try_from((cut.note_at + into) / per_ms).unwrap_or(i64::MAX);
		Some((ms(start_in), ms(end_in)))
	}
}

/// What whisper.cpp's abort callback reads while Whisper hears a note: the
/// attempt's deadline, and the server's shutdown.
struct Watch<'a> {
	deadline: Instant,
	cancel: &'a CancellationToken,
}

/// whisper.cpp's abort callback, checked as it computes: true ends the run.
///
/// Not `whisper-rs`'s `set_abort_callback_safe`: in 0.16.0 it hands C a
/// pointer to a `Box<dyn FnMut>` and reads it back as the closure's own type,
/// which hung the first run on real notes. This one reads back exactly what
/// it was given.
unsafe extern "C" fn should_abort(data: *mut c_void) -> bool {
	// SAFETY: `data` is the `Watch` `Whisper::transcribe` registered with this
	// callback, alive until the run that calls this returns, and only read.
	let watch = unsafe { &*data.cast::<Watch<'_>>() };
	watch.cancel.is_cancelled() || Instant::now() >= watch.deadline
}

/// Refuses `path`, which `variable` names, unless a file is there: a path
/// with nothing at it, with a directory at it, or that cannot be looked at
/// (no permission on a directory above it) each says which. Errors name the
/// variable, never the path or the filesystem's error.
fn model_file(path: &Path, variable: &str) -> anyhow::Result<()> {
	match path.metadata() {
		Ok(metadata) if metadata.is_file() => Ok(()),
		Ok(_) => anyhow::bail!("{variable} is not a file: it must name the model file itself"),
		Err(err) if err.kind() == std::io::ErrorKind::NotFound => anyhow::bail!("{variable} is not there: run `{FETCH}`"),
		Err(_) => anyhow::bail!("{variable} cannot be looked at: check its directory's permissions"),
	}
}

fn vad_context(threads: usize) -> anyhow::Result<WhisperVadContextParams> {
	let mut params = WhisperVadContextParams::new();
	params.set_n_threads(i32::try_from(threads)?);
	params.set_use_gpu(false);
	Ok(params)
}

/// The sample `centiseconds` into a note of `len` samples (160 samples a
/// centisecond at 16 kHz), held within it.
fn sample_at(centiseconds: f32, len: usize) -> usize {
	// Rounded to a whole sample; a VAD timestamp is never negative or past
	// the note, and both ends are clamped in case it were.
	#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
	let sample = (centiseconds.max(0.0) * 160.0).round() as usize;
	sample.min(len)
}

/// [`Outcome::Failed`], counted: the engine failed this attempt at `step`,
/// a fixed phrase and never what was said (#1184).
///
/// Each attempt is its own
/// event, whether or not another follows it.
pub(super) fn engine_failed(step: &'static str) -> Outcome {
	Failure::alone(Step::TranscribeEngine, &step);
	Outcome::Failed
}

/// A note decoded, or why not.
#[derive(Debug, PartialEq)]
enum Decoded {
	Pcm(Vec<f32>),
	/// ffmpeg ran and could not decode it: the note's own.
	Unreadable,
	TooLong,
	Deadline,
	/// The box failed it, not the note: no scratch directory, a file not
	/// written or read, or ffmpeg not started, not watched, or killed.
	/// Counted when made ([`host_failed`]).
	Host,
}

impl Decoded {
	/// The samples, or what the attempt is kept as without them.
	fn pcm(self) -> Result<Vec<f32>, Outcome> {
		match self {
			Self::Pcm(pcm) => Ok(pcm),
			Self::Unreadable => Err(Outcome::Unreadable),
			Self::TooLong => Err(Outcome::TooLong),
			Self::Deadline => Err(Outcome::Deadline),
			Self::Host => Err(Outcome::Failed),
		}
	}
}

/// [`Decoded::Host`], counted: the box failed this decode at `step`, a
/// fixed phrase (#1184), and the kind of OS error, never its text or a path.
fn host_failed(step: &'static str, why: Option<std::io::ErrorKind>) -> Decoded {
	match why {
		Some(why) => Failure::alone(Step::TranscribeDecodeHost, &format_args!("{step} ({why:?})")),
		None => Failure::alone(Step::TranscribeDecodeHost, &step),
	}
	Decoded::Host
}

/// `audio` as 16 kHz mono samples, decoded by ffmpeg in a private temporary
/// directory that is removed on return.
///
/// Bound: ffmpeg that cannot write its output (a full drive) exits nonzero, as
/// it does on a note it can't read, so that reads as [`Decoded::Unreadable`].
fn decode(audio: &[u8], deadline: Instant, cancel: &CancellationToken) -> Result<Decoded, Cancelled> {
	decode_in(scratch(), audio, deadline, cancel)
}

/// [`decode`] in `scratch`, as it was made or not.
fn decode_in(scratch: std::io::Result<tempfile::TempDir>, audio: &[u8], deadline: Instant, cancel: &CancellationToken) -> Result<Decoded, Cancelled> {
	let scratch = match scratch {
		Ok(scratch) => scratch,
		Err(err) => return Ok(host_failed("no scratch directory", Some(err.kind()))),
	};
	let (note, pcm) = (scratch.path().join("note"), scratch.path().join("pcm"));
	if let Err(err) = std::fs::write(&note, audio) {
		return Ok(host_failed("the note was not written to scratch", Some(err.kind())));
	}
	let child = match ffmpeg(&note, &pcm).spawn() {
		Ok(child) => child,
		Err(err) => return Ok(host_failed("ffmpeg did not start", Some(err.kind()))),
	};
	match finish(child, deadline, cancel)? {
		Finished::Succeeded => {}
		Finished::Failed => return Ok(Decoded::Unreadable),
		Finished::Lost => return Ok(host_failed("ffmpeg was killed or could not be waited for", None)),
		Finished::Deadline => return Ok(Decoded::Deadline),
	}
	let bytes = match std::fs::read(&pcm) {
		Ok(bytes) => bytes,
		Err(err) => return Ok(host_failed("the decoded samples were not read", Some(err.kind()))),
	};
	let samples: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
	Ok(if samples.is_empty() {
		Decoded::Unreadable
	} else if samples.len() > MAX_SECONDS * SAMPLE_RATE {
		Decoded::TooLong
	} else {
		Decoded::Pcm(samples)
	})
}

/// A fresh directory only this process's user can enter (`0700`), removed
/// when dropped. tempfile's own default is `0777` less the umask, `0755`
/// under the usual one, which would let any local user read a note while it
/// decodes.
fn scratch() -> std::io::Result<tempfile::TempDir> {
	use std::os::unix::fs::PermissionsExt as _;
	tempfile::Builder::new().prefix("voice-note-").permissions(std::fs::Permissions::from_mode(0o700)).tempdir()
}

/// ffmpeg decoding `note` into raw little-endian f32 at `pcm`, at most
/// [`DECODE_SECONDS`] of it. Silent: its output would name the file and
/// codec.
fn ffmpeg(note: &PathBuf, pcm: &PathBuf) -> Command {
	let mut command = Command::new(FFMPEG);
	command
		.args(["-nostdin", "-loglevel", "quiet", "-i"])
		.arg(note)
		.args(["-t", DECODE_SECONDS, "-vn", "-ac", "1", "-ar", "16000", "-f", "f32le", "-y"])
		.arg(pcm)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null());
	command
}

enum Finished {
	Succeeded,
	/// It exited saying it failed.
	Failed,
	/// It ended without saying anything: a signal, or it could not be waited
	/// for. The kernel's OOM kill most likely; a note that crashes ffmpeg looks
	/// the same, and is taken for the box's.
	Lost,
	Deadline,
}

/// Waits for `child`, killing it at `deadline` or once `cancel` fires.
fn finish(mut child: Child, deadline: Instant, cancel: &CancellationToken) -> Result<Finished, Cancelled> {
	loop {
		match child.try_wait() {
			Ok(Some(status)) => {
				// Killed as the server stops: neither's failure.
				if status.code().is_none() && cancel.is_cancelled() {
					return Err(Cancelled);
				}
				return Ok(match status.code() {
					Some(0) => Finished::Succeeded,
					Some(_) => Finished::Failed,
					None => Finished::Lost,
				});
			}
			Ok(None) => {}
			Err(_) => {
				let _ = child.kill();
				let _ = child.wait();
				return Ok(Finished::Lost);
			}
		}
		let cancelled = cancel.is_cancelled();
		if cancelled || Instant::now() >= deadline {
			let _ = child.kill();
			let _ = child.wait();
			return if cancelled { Err(Cancelled) } else { Ok(Finished::Deadline) };
		}
		std::thread::sleep(DECODE_POLL);
	}
}

#[cfg(test)]
mod tests {
	//! The decode half runs against a real ffmpeg, which CI's runners and the
	//! image both have; a test skips when it is missing. Whisper itself needs
	//! a model file, so it is exercised through `pass`'s fake and by hand;
	//! what `Whisper::load` refuses, short of a real model, is tested here.

	use super::{
		decode, decode_in, engine_failed, finish, main_language, plan_runs, sample_at, words, Cancelled, Cut, Decode, Decoded, Finished, Hear as _, Heard, Planned, Run, Spoken,
		Token, Whisper, DECODE_SECONDS, MAX_SECONDS, SAMPLE_RATE,
	};
	use crate::failure::{counted::failures, Step};
	use metrics_util::debugging::DebuggingRecorder;
	use std::path::{Path, PathBuf};
	use std::process::{Command, Stdio};
	use std::time::{Duration, Instant};
	use tokio_util::sync::CancellationToken;
	use voice_repo::transcript::Outcome;

	fn have_ffmpeg() -> bool {
		Command::new("ffmpeg")
			.arg("-version")
			.stdout(Stdio::null())
			.stderr(Stdio::null())
			.status()
			.is_ok_and(|status| status.success())
	}

	/// `seconds` of a tone, encoded by ffmpeg as `format` (`webm`, `ogg` or
	/// `ipod`, the m4a muxer, whose index comes last as the phone's does).
	fn encoded(seconds: u32, format: &str, codec: &str) -> Vec<u8> {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("take");
		let status = Command::new("ffmpeg")
			.args(["-nostdin", "-loglevel", "quiet", "-f", "lavfi", "-i"])
			.arg(String::from("sine=frequency=440:sample_rate=48000:duration=") + &seconds.to_string())
			.args(["-c:a", codec, "-f", format, "-y"])
			.arg(&path)
			.status()
			.unwrap();
		assert!(status.success());
		std::fs::read(path).unwrap()
	}

	fn later() -> Instant {
		Instant::now() + Duration::from_secs(60)
	}

	/// Only a verbatim decode's English runs read the prompt (IW2).
	#[test]
	fn only_a_verbatim_decodes_english_runs_read_the_prompt() {
		assert!(Decode::Verbatim.prompts("en"));
		for language in ["ko", "ja", "", "EN"] {
			assert!(!Decode::Verbatim.prompts(language), "{language}");
		}
		for language in ["en", "ko"] {
			assert!(!Decode::Plain.prompts(language), "{language}");
		}
	}

	/// The prompt fits what whisper.cpp keeps of one even at a token per
	/// byte, so `Whisper::load` cannot refuse it on any model.
	#[test]
	fn the_prompt_fits_whisper_cpps_prompt_context() {
		assert!(crate::transcribe::verbatim::PROMPT.len() <= super::PROMPT_TOKENS);
	}

	/// A take with audible fillers, heard by the real model both ways
	/// (paulgsc/some-ui#2933, IW2): the verbatim decode keeps fillers the
	/// plain one drops. No model runs in CI, so it is ignored there; run it
	/// with the models fetched (`whisper fetch`) and espeak-ng installed:
	///
	/// ```sh
	/// TRANSCRIBE_TEST_MODELS=/path/to/models \
	///   cargo test -p file_host verbatim_keeps_fillers -- --ignored --nocapture
	/// ```
	#[test]
	#[ignore = "needs the whisper models and espeak-ng"]
	fn verbatim_keeps_fillers_the_plain_decode_drops() {
		use crate::transcribe::verbatim::is_filler;
		#[allow(clippy::disallowed_methods)] // A test's own switch, as INSTA_UPDATE is, not configuration (#484).
		let models = PathBuf::from(std::env::var("TRANSCRIBE_TEST_MODELS").unwrap());
		let whisper = Whisper::load(&models.join("ggml-small-q5_1.bin"), &models.join("ggml-silero-v5.1.2.bin"), 2).unwrap();
		let dir = tempfile::tempdir().unwrap();
		let (wav, take) = (dir.path().join("take.wav"), dir.path().join("take.webm"));
		// Fillers as a person says them: quiet, low and drawn out. espeak-ng
		// says a written "um" as crisply as any word, which Whisper keeps
		// either way, so it shows nothing.
		let soft = |filler: &str| [r#"<prosody volume="x-soft" rate="x-slow" pitch="low">"#, filler, "</prosody>"].concat();
		let said = [
			"<speak>",
			&soft("ummm"),
			" so ",
			&soft("uhh"),
			" I was working on the server, and ",
			&soft("umm"),
			" the build was ",
			&soft("uhhh"),
			" really slow. ",
			&soft("hmmm"),
			" So I ",
			&soft("err"),
			" I split the job in two, and ",
			&soft("uhh"),
			" that fixed it.</speak>",
		]
		.concat();
		assert!(Command::new("espeak-ng")
			.args(["-m", "-v", "en-us", "-s", "150", "-w"])
			.arg(&wav)
			.arg(&said)
			.status()
			.unwrap()
			.success());
		let encoded = Command::new("ffmpeg")
			.args(["-nostdin", "-loglevel", "quiet", "-i"])
			.arg(&wav)
			.args(["-c:a", "libopus", "-b:a", "32k", "-f", "webm", "-y"])
			.arg(&take)
			.status()
			.unwrap();
		assert!(encoded.success());
		let audio = std::fs::read(&take).unwrap();
		let fillers = |decoding| {
			let deadline = Instant::now() + Duration::from_secs(600);
			let Ok(Heard {
				outcome: Outcome::Heard { text, words, .. },
				..
			}) = whisper.hear(&audio, decoding, None, deadline, &CancellationToken::new())
			else {
				panic!("not heard");
			};
			(words.iter().filter(|word| is_filler(&word.text)).count(), text)
		};
		let (plain, verbatim) = (fillers(Decode::Plain), fillers(Decode::Verbatim));
		// Seven said. Run by hand (IW2's PR): plain kept 4, verbatim 6.
		assert!(verbatim.0 > plain.0, "plain {plain:?}, verbatim {verbatim:?}");
	}

	#[test]
	fn the_phones_containers_decode_to_16_khz_mono() {
		if !have_ffmpeg() {
			return;
		}
		for (format, codec) in [("webm", "libopus"), ("ogg", "libopus"), ("ipod", "aac")] {
			let Ok(Decoded::Pcm(pcm)) = decode(&encoded(3, format, codec), later(), &CancellationToken::new()) else {
				panic!("{format} did not decode");
			};
			let seconds = pcm.len() / SAMPLE_RATE;
			assert!((2..=3).contains(&seconds), "{format}: {seconds} s");
		}
	}

	/// #1184: a decode the box failed is the box's, counted, never a note
	/// that does not decode, which counts nothing.
	#[test]
	fn a_decode_the_box_failed_is_counted_and_never_the_notes() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		let no_scratch = || Err(std::io::Error::from(std::io::ErrorKind::StorageFull));
		let far = Instant::now() + Duration::from_secs(60);
		let decoded = metrics::with_local_recorder(&recorder, || decode_in(no_scratch(), b"any", far, &CancellationToken::new()));
		assert_eq!(decoded, Ok(Decoded::Host));
		assert_eq!(Decoded::Host.pcm(), Err(Outcome::Failed), "kept as failed, never as unreadable");
		assert_eq!(Decoded::Unreadable.pcm(), Err(Outcome::Unreadable));
		assert_eq!(failures(&snapshotter, Step::TranscribeDecodeHost), Some(1));

		// A note that is not audio, and a deadline passed, are neither's failure.
		if have_ffmpeg() {
			let take = encoded(3, "webm", "libopus");
			metrics::with_local_recorder(&recorder, || {
				assert_eq!(decode(b"not audio at all", far, &CancellationToken::new()), Ok(Decoded::Unreadable));
				assert_eq!(decode(&take, Instant::now(), &CancellationToken::new()), Ok(Decoded::Deadline));
			});
			assert_eq!(failures(&snapshotter, Step::TranscribeDecodeHost), Some(0), "drained above, and not counted since");
		}

		// Killed, it said nothing of the note; exiting 1, it did.
		let ended = |script: &str| finish(Command::new("sh").args(["-c", script]).spawn().unwrap(), far, &CancellationToken::new());
		assert!(matches!(ended("kill -9 $$"), Ok(Finished::Lost)));
		assert!(matches!(ended("exit 1"), Ok(Finished::Failed)));
		let stopping = CancellationToken::new();
		stopping.cancel();
		assert!(matches!(
			finish(Command::new("sh").args(["-c", "kill -9 $$"]).spawn().unwrap(), far, &stopping),
			Err(Cancelled)
		));
		assert!(matches!(ended("exit 0"), Ok(Finished::Succeeded)));
	}

	/// #1184: each attempt the engine failed is one count.
	#[test]
	fn an_attempt_the_engine_failed_is_counted_once() {
		let recorder = DebuggingRecorder::new();
		let snapshotter = recorder.snapshotter();
		assert_eq!(metrics::with_local_recorder(&recorder, || engine_failed("a step")), Outcome::Failed);
		assert_eq!(failures(&snapshotter, Step::TranscribeEngine), Some(1));
	}

	#[test]
	fn what_is_not_audio_is_unreadable_and_a_passed_deadline_stops_the_decode() {
		if !have_ffmpeg() {
			return;
		}
		assert_eq!(decode(b"not audio at all", later(), &CancellationToken::new()), Ok(Decoded::Unreadable));
		let take = encoded(3, "webm", "libopus");
		assert_eq!(decode(&take, Instant::now(), &CancellationToken::new()), Ok(Decoded::Deadline));
		let cancel = CancellationToken::new();
		cancel.cancel();
		assert_eq!(decode(&take, later(), &cancel), Err(super::Cancelled));
	}

	#[test]
	fn a_note_past_the_longest_is_too_long() {
		if !have_ffmpeg() {
			return;
		}
		let long = encoded(u32::try_from(MAX_SECONDS).unwrap() + 5, "ogg", "libopus");
		assert_eq!(decode(&long, later(), &CancellationToken::new()), Ok(Decoded::TooLong));
	}

	/// docs/identity.md invariant 23: the one place audio sits outside the
	/// tables is a directory no other user can enter.
	#[test]
	fn a_note_decodes_in_a_directory_only_its_owner_can_enter() {
		use std::os::unix::fs::PermissionsExt as _;
		let dir = super::scratch().unwrap();
		assert_eq!(dir.path().metadata().unwrap().permissions().mode() & 0o777, 0o700);
	}

	#[test]
	fn the_decode_stops_one_second_past_the_longest_note() {
		assert_eq!(DECODE_SECONDS.parse::<usize>().unwrap(), MAX_SECONDS + 1);
	}

	/// Why `Whisper::load` refused `model` and `vad_model`.
	fn refusal(model: &Path, vad_model: &Path) -> String {
		let Err(err) = Whisper::load(model, vad_model, 1) else {
			panic!("loaded");
		};
		err.to_string()
	}

	/// #476: a box that never fetched the models hears that they are not
	/// there, and how to get them, not that they do not load.
	#[test]
	fn a_model_that_is_not_there_says_so_and_how_to_get_it() {
		let dir = tempfile::tempdir().unwrap();
		let (model, vad) = (dir.path().join("ggml-small-q5_1.bin"), dir.path().join("ggml-silero-v5.1.2.bin"));
		assert_eq!(refusal(&model, &vad), "transcribe::MODEL is not there: run `nix develop .#whisper -c whisper fetch`");
		std::fs::write(&model, b"not a model").unwrap();
		assert_eq!(refusal(&model, &vad), "transcribe::VAD_MODEL is not there: run `nix develop .#whisper -c whisper fetch`");
	}

	#[test]
	fn a_directory_where_a_model_goes_is_not_a_model_file() {
		let dir = tempfile::tempdir().unwrap();
		let (model, vad) = (dir.path().join("ggml-small-q5_1.bin"), dir.path().join("ggml-silero-v5.1.2.bin"));
		std::fs::create_dir(&model).unwrap();
		assert_eq!(refusal(&model, &vad), "transcribe::MODEL is not a file: it must name the model file itself");
	}

	/// A model behind a directory nobody may enter is not called missing, and
	/// the same for the VAD model.
	#[test]
	fn a_model_that_cannot_be_looked_at_says_so() {
		use std::os::unix::fs::PermissionsExt as _;
		let dir = tempfile::tempdir().unwrap();
		let locked = dir.path().join("locked");
		std::fs::create_dir(&locked).unwrap();
		// A file that is there, and a path nobody may look past.
		let (there, hidden) = (dir.path().join("ggml-small-q5_1.bin"), locked.join("ggml-silero-v5.1.2.bin"));
		std::fs::write(&there, b"not a model").unwrap();
		std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
		// Root ignores modes, so where the locked directory still reads (a
		// test run as root), there is nothing to show and the test skips.
		let refused = std::fs::read_dir(&locked).is_err().then(|| (refusal(&hidden, &there), refusal(&there, &hidden)));
		std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
		let Some((model_refused, vad_refused)) = refused else {
			return;
		};
		assert_eq!(model_refused, "transcribe::MODEL cannot be looked at: check its directory's permissions");
		assert_eq!(vad_refused, "transcribe::VAD_MODEL cannot be looked at: check its directory's permissions");
	}

	#[test]
	fn a_model_that_is_there_and_does_not_load_says_it_does_not_load() {
		let dir = tempfile::tempdir().unwrap();
		let (model, vad) = (dir.path().join("ggml-small-q5_1.bin"), dir.path().join("ggml-silero-v5.1.2.bin"));
		std::fs::write(&model, b"not a model").unwrap();
		std::fs::write(&vad, b"not a model either").unwrap();
		assert_eq!(refusal(&model, &vad), "transcribe::MODEL does not load as a whisper.cpp model");
	}

	#[test]
	fn a_vad_timestamp_lands_inside_the_note() {
		assert_eq!(sample_at(0.0, 100), 0);
		assert_eq!(sample_at(0.5, 1_000), 80);
		assert_eq!(sample_at(-3.0, 1_000), 0);
		assert_eq!(sample_at(1e9, 1_000), 1_000);
	}

	/// A token as whisper.cpp gives one: its text, timed in centiseconds.
	fn token(text: &str, start_cs: i64, end_cs: i64) -> Token {
		Token {
			bytes: text.as_bytes().to_vec(),
			special: false,
			p: 0.9,
			plog: 0.9_f32.ln(),
			start_cs,
			end_cs,
		}
	}

	fn special(text: &str, at_cs: i64) -> Token {
		Token {
			special: true,
			..token(text, at_cs, at_cs)
		}
	}

	fn spoken(text: &str, start_ms: i64, end_ms: i64) -> Spoken {
		Spoken {
			text: text.to_owned(),
			start_ms,
			end_ms,
			p: f64::from(0.9_f32),
		}
	}

	/// A segment's signals read as Whisper's own do (HEARD1): its text
	/// tokens' mean log-probability, a loop's text compressing far better
	/// than speech's, and how loud the speech was.
	#[test]
	fn a_segments_signals_read_as_whispers() {
		let tokens = [special("[_BEG_]", 0), Token { plog: -2.0, ..token(" a", 0, 1) }, Token { plog: -1.0, ..token(" b", 1, 2) }];
		assert!((super::avg_logprob(&tokens) - -1.5).abs() < 1e-9, "special tokens are not text");
		assert!(super::avg_logprob(&[special("[_BEG_]", 0)]).abs() < f64::EPSILON);
		let looped = super::compression_ratio(&"the same words again ".repeat(12));
		let said = super::compression_ratio("an immutable borrow holds a reference that doesn't move");
		assert!(
			looped > super::super::verdict::COMPRESSION_CEILING && said < super::super::verdict::COMPRESSION_CEILING,
			"{looped} {said}"
		);
		assert!(super::compression_ratio("").abs() < f64::EPSILON);
		let (peak, rms) = super::loudness(&[0.5, -0.5, 0.5, -0.5]);
		assert!((peak - -6.0206).abs() < 1e-3 && (rms - -6.0206).abs() < 1e-3, "{peak} {rms}");
		assert_eq!(super::loudness(&[0.0; 4]), (f64::NEG_INFINITY, f64::NEG_INFINITY));
	}

	/// What a segment of tokens looks like out of whisper.cpp: its special
	/// tokens around the text, words in pieces, punctuation on its own, and
	/// a Korean syllable split between two tokens mid-character.
	#[test]
	fn tokens_join_into_words_on_the_space_that_opens_each() {
		let syllable = "은".as_bytes();
		let tokens = [
			special("[_BEG_]", 0),
			token(" The", 0, 12),
			token(" par", 12, 30),
			token("ticle", 30, 55),
			Token {
				bytes: [b" ", &syllable[..1]].concat(),
				..token("", 60, 70)
			},
			Token {
				bytes: syllable[1..].to_vec(),
				..token("", 70, 80)
			},
			token(" again", 85, 120),
			token(",", 120, 121),
			special("[_TT_121]", 121),
			token(" said", 130, 150),
			token(" ", 150, 151),
			token(" out", 160, 170),
			token(" loud.", 170, 200),
			special("[_EOT_]", 200),
		];
		assert_eq!(
			words(&tokens),
			[
				spoken("The", 0, 120),
				spoken("particle", 120, 550),
				spoken("은", 600, 800),
				spoken("again,", 850, 1210),
				spoken("said", 1300, 1500),
				spoken("out", 1600, 1700),
				spoken("loud.", 1700, 2000),
			],
			"pieces join, specials and a bare space are left out, and the syllable is whole"
		);
	}

	/// A word is as sure as its least sure token (paulgsc/server#577); what
	/// whisper.cpp reports passes through as it is, for `voice_repo` to hold.
	#[test]
	fn a_word_is_as_sure_as_its_least_sure_token() {
		let sure = |text: &str, p: f32| Token { p, ..token(text, 0, 10) };
		let tokens = [sure(" par", 0.95), sure("ticle", 0.4), sure(",", f32::NAN), sure(" sure", 0.8), sure(" over", 1.5)];
		let p: Vec<f64> = words(&tokens).into_iter().map(|word| word.p).collect();
		assert_eq!(p, [0.4_f32.into(), 0.8_f32.into(), 1.5]);
	}

	/// Each cut a second or longer is heard in its own language (ST23): a
	/// Korean phrase inside an English take is heard as Korean. A short cut
	/// joins the run before it, and so does one whose detection fails; the
	/// note's language is the one heard for longest.
	#[test]
	fn each_cut_is_heard_in_its_own_language_and_short_ones_join_the_run_before() {
		let (speech, cuts) = speech_of(&[2_000, 500, 3_000, 1_500, 1_200]);
		let mut asked = Vec::new();
		let languages = [Some(("en", 0.9)), None, Some(("ko", 0.8)), Some(("en", 0.95)), None];
		let Planned::Runs(runs) = plan(&speech, &cuts, later(), &CancellationToken::new(), |samples| {
			let n = which_cut(samples);
			asked.push(n);
			languages[n].map(|(language, p)| (String::from(language), p))
		}) else {
			panic!("no runs");
		};
		assert_eq!(asked, [0, 2, 3, 4], "the half-second cut is not asked about");
		let run = |language: &str, p: f64, at_ms: usize, len_ms: usize| Run {
			language: String::from(language),
			p,
			at: at_ms * SAMPLE_RATE / 1000,
			len: len_ms * SAMPLE_RATE / 1000,
		};
		assert_eq!(runs, [run("en", 0.9, 0, 2_500), run("ko", 0.8, 2_500, 3_000), run("en", 0.95, 5_500, 2_700)]);
		assert_eq!(main_language(&runs), (String::from("en"), 0.95));
		// HEARD1: a kind said in English is heard as one English run over the
		// whole speech, with the surest English detection.
		assert_eq!(super::held_to(&runs, "en"), [run("en", 0.95, 0, 8_200)]);
		assert_eq!(super::held_to(&runs, "pt"), [run("pt", 0.0, 0, 8_200)], "never detected: no probability");
		let never = |_: &[f32]| None;
		assert_eq!(
			plan(&speech, &cuts, later(), &CancellationToken::new(), never),
			Planned::Undetected,
			"nothing to hear in a language nobody could tell"
		);
		let english = |_: &[f32]| Some((String::from("en"), 1.0));
		assert_eq!(plan(&[], &[], later(), &CancellationToken::new(), english), Planned::Undetected);
	}

	/// [`plan_runs`] on a box with all the time it needs: every detection
	/// picked is affordable.
	fn plan(speech: &[f32], cuts: &[Cut], deadline: Instant, cancel: &CancellationToken, detect: impl FnMut(&[f32]) -> Option<(String, f64)>) -> Planned {
		plan_runs(speech, cuts, deadline, cancel, detect, |_| true)
	}

	/// TR2 (C897): a hearing's detections are bounded by its speech's
	/// length, never by its pauses. Generated over every number of cuts from
	/// 1 to 60 and every cut length from half a second to 40 seconds, in
	/// three shapes (all alike, growing, alternating short and long): the
	/// first cut is always detected; no more than `most_detections` are; only
	/// cuts a second or longer are, after the first; a take with no more such
	/// cuts than that has every one detected, as ST23 had it; and the cuts
	/// detected are the longest.
	#[test]
	fn a_takes_detections_are_bounded_by_its_length_not_its_pauses() {
		let shapes: [&dyn Fn(usize, usize) -> usize; 3] = [&|_, len| len, &|n, len| len + n * 250, &|n, len| if n % 2 == 0 { 600 } else { len }];
		for count in 1..=60 {
			for len_ms in [500, 900, 1_000, 1_900, 7_900, 15_000, 40_000] {
				for shape in shapes {
					let lens: Vec<usize> = (0..count).map(|n| shape(n, len_ms)).collect();
					let (speech, cuts) = speech_of(&lens);
					let picked = super::detected_cuts(&cuts, speech.len());
					let detected: Vec<usize> = (0..count).filter(|&n| picked[n]).collect();
					let long: Vec<usize> = (1..count).filter(|&n| lens[n] >= super::DETECT_MIN_MS).collect();
					let most = super::most_detections(speech.len());
					assert!(picked[0], "{lens:?}: the first cut");
					assert!(
						detected.len() <= most,
						"{lens:?}: {} detections for {} windows",
						detected.len(),
						super::windows(speech.len())
					);
					assert!(detected.iter().skip(1).all(|n| long.contains(n)), "{lens:?}: only cuts a second or longer");
					if long.len() < most {
						assert_eq!(detected.len(), long.len() + 1, "{lens:?}: every cut ST23 would detect");
					}
					let shortest_picked = detected.iter().skip(1).map(|&n| lens[n]).min();
					let longest_left = long.iter().filter(|n| !picked[**n]).map(|&n| lens[n]).max();
					if let (Some(picked), Some(left)) = (shortest_picked, longest_left) {
						assert!(picked >= left, "{lens:?}: a {left} ms cut left for a {picked} ms one");
					}
					// The plan detects exactly the cuts picked, and its runs cover
					// the whole speech, end to end.
					let mut asked = Vec::new();
					let Planned::Runs(runs) = plan(&speech, &cuts, later(), &CancellationToken::new(), |samples| {
						asked.push(which_cut(samples));
						Some((String::from(if asked.len() % 2 == 0 { "ko" } else { "en" }), 0.9))
					}) else {
						panic!("no runs");
					};
					assert_eq!(asked, detected, "{lens:?}");
					assert_eq!((runs[0].at, runs.iter().map(|run| run.len).sum::<usize>()), (0, speech.len()), "{lens:?}");
				}
			}
		}
	}

	/// TR2 (C897): a hearing on a slow or loaded box detects less rather than
	/// runs to its deadline. Generated over what one encoder pass costs, from
	/// a second to two minutes, every speech length from a second to the ten
	/// minutes the worker hears, and a cut every two seconds: on a clock
	/// that moves by a pass at each detection, planning stops detecting while
	/// the decode still has `DECODE_PASSES_PER_WINDOW` passes a window, and a
	/// pass a run, before the deadline, whenever the first detection left
	/// it that. A box fast enough for every pick detects every one.
	#[test]
	fn detection_leaves_the_decode_its_time_on_every_box() {
		let deadline = Duration::from_secs(600);
		for pass_s in [1, 4, 8, 16, 30, 60, 120] {
			let pass = Duration::from_secs(pass_s);
			for speech_s in [1, 10, 30, 31, 60, 80, 120, 240, 600] {
				// A cut every two seconds, or as many as `speech_of` can tell
				// apart over the longest speech.
				let len_ms = 2_000.max(speech_s * 1_000 / 200);
				let lens = vec![len_ms; speech_s * 1_000 / len_ms + 1];
				let (speech, cuts) = speech_of(&lens);
				let start = Instant::now();
				let clock = std::cell::Cell::new(Duration::ZERO);
				let planned = plan_runs(
					&speech,
					&cuts,
					later(),
					&CancellationToken::new(),
					|samples| {
						clock.set(clock.get() + pass);
						Some((String::from(if which_cut(samples).is_multiple_of(3) { "en" } else { "ko" }), 0.9))
					},
					|runs| super::leaves_the_decode_its_time(start + clock.get(), start + deadline, pass, speech.len(), runs),
				);
				let Planned::Runs(runs) = planned else { panic!("no runs") };
				let windows = u32::try_from(super::windows(speech.len())).unwrap();
				let decode = |runs: usize| pass * (super::DECODE_PASSES_PER_WINDOW * windows + u32::try_from(runs).unwrap() - 1);
				let took = clock.get() + decode(runs.len());
				if pass + decode(1) <= deadline {
					assert!(took <= deadline, "a {pass_s} s pass, {speech_s} s of speech: {took:?} with {} runs", runs.len());
				}
				let picked = super::detected_cuts(&cuts, speech.len()).iter().filter(|picked| **picked).count();
				let detections = u32::try_from(picked).unwrap();
				if pass * (2 * detections + super::DECODE_PASSES_PER_WINDOW * windows + 1) <= deadline {
					assert_eq!(clock.get(), pass * detections, "a {pass_s} s pass, {speech_s} s of speech: room for every pick");
				}
			}
		}
	}

	/// Speech of cuts `lens_ms` long, run end to end, each cut's samples its
	/// own index (cut 2 is all `2.0`), and where each was cut from.
	fn speech_of(lens_ms: &[usize]) -> (Vec<f32>, Vec<Cut>) {
		let mut speech = Vec::new();
		let mut cuts = Vec::new();
		for (n, len_ms) in lens_ms.iter().enumerate() {
			let len = len_ms * SAMPLE_RATE / 1000;
			cuts.push(Cut {
				speech_at: speech.len(),
				note_at: speech.len() * 2,
				len,
			});
			speech.resize(speech.len() + len, f32::from(u8::try_from(n).unwrap()));
		}
		(speech, cuts)
	}

	/// Which of [`speech_of`]'s cuts `samples` are; a slice that runs into
	/// another cut's samples fails the test.
	fn which_cut(samples: &[f32]) -> usize {
		let n = samples[0].to_bits();
		assert!(samples.iter().all(|sample| sample.to_bits() == n), "a detection was handed more than one cut");
		(0..=u8::MAX).position(|i| f32::from(i).to_bits() == n).unwrap()
	}

	/// paulgsc/server#594: a cut's language is detected from that cut alone,
	/// so a short Korean cut before long English speech is not told from the
	/// English after it. The detector is handed exactly each cut's samples.
	#[test]
	fn a_detection_is_handed_only_its_own_cut() {
		let (speech, cuts) = speech_of(&[1_500, 1_000, 20_000, 300, 2_000]);
		let mut handed: Vec<Vec<f32>> = Vec::new();
		let planned = plan(&speech, &cuts, later(), &CancellationToken::new(), |samples| {
			handed.push(samples.to_vec());
			Some((String::from(if which_cut(samples) == 1 { "ko" } else { "en" }), 0.9))
		});
		assert!(matches!(planned, Planned::Runs(_)));
		let expected: Vec<Vec<f32>> = [0, 1, 2, 4].iter().map(|&n| speech[cuts[n].speech_at..cuts[n].speech_at + cuts[n].len].to_vec()).collect();
		assert_eq!(handed, expected, "each cut's own samples, from its start to its end, and nothing after");
	}

	/// paulgsc/server#594: each detection is an encoder pass, so the shutdown
	/// and the deadline stop the planning between detections, and the attempt
	/// ends as it does between runs.
	#[test]
	fn cancellation_and_the_deadline_stop_planning_between_detections() {
		let (speech, cuts) = speech_of(&[2_000, 2_000, 2_000, 2_000]);
		let cancel = CancellationToken::new();
		let mut asked = 0;
		let planned = plan(&speech, &cuts, later(), &cancel, |_| {
			asked += 1;
			if asked == 2 {
				cancel.cancel();
			}
			Some((String::from("en"), 0.9))
		});
		assert_eq!(planned, Planned::Stopped(Err(super::Cancelled)));
		assert_eq!(asked, 2, "no detection runs once the server is shutting down");

		let deadline = Instant::now() + Duration::from_millis(500);
		let mut asked = 0;
		let planned = plan(&speech, &cuts, deadline, &CancellationToken::new(), |_| {
			asked += 1;
			if asked == 2 {
				std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
			}
			Some((String::from("en"), 0.9))
		});
		assert_eq!(planned, Planned::Stopped(Ok(Outcome::Deadline)));
		assert_eq!(asked, 2, "no detection runs past the deadline");

		let mut asked = 0;
		let planned = plan(&speech, &cuts, Instant::now(), &CancellationToken::new(), |_| {
			asked += 1;
			None
		});
		assert_eq!((planned, asked), (Planned::Stopped(Ok(Outcome::Deadline)), 0), "a passed deadline runs none");
	}

	#[test]
	fn a_segment_of_only_special_tokens_has_no_words() {
		assert_eq!(words(&[special("[_BEG_]", 0), special("[_TT_50]", 50)]), []);
		assert_eq!(words(&[]), []);
	}

	/// Whisper heard only the speech the VAD found, run end to end; a word's
	/// time is moved back to where that speech sits in the note.
	#[test]
	fn a_word_is_timed_in_the_note_not_in_the_speech_cut_from_it() {
		let ms = |ms: usize| ms * SAMPLE_RATE / 1000;
		// Speech from 1.0 s to 2.0 s and from 5.0 s to 5.5 s of the note.
		let cuts = [
			Cut {
				speech_at: 0,
				note_at: ms(1_000),
				len: ms(1_000),
			},
			Cut {
				speech_at: ms(1_000),
				note_at: ms(5_000),
				len: ms(500),
			},
		];
		let at = |start_ms, end_ms| Cut::in_note(&cuts, 0, start_ms, end_ms).unwrap();
		assert_eq!(at(0, 250), (1_000, 1_250));
		assert_eq!(at(1_200, 1_400), (5_200, 5_400), "in the second cut");
		// A word ends within the cut it starts in, so none spans the silence
		// between two cuts: one ending just past its cut, or exactly where
		// the next begins, ends with its cut; one starting there is the next's.
		assert_eq!(at(900, 1_100), (1_900, 2_000));
		assert_eq!(at(800, 1_000), (1_800, 2_000));
		assert_eq!(at(1_000, 1_100), (5_000, 5_100));
		// Whisper times past the speech it heard, before it, or backwards:
		// held to it.
		assert_eq!(at(1_300, 9_000), (5_300, 5_500));
		assert_eq!(at(-40, 100), (1_000, 1_100));
		assert_eq!(at(400, 300), (1_400, 1_400));
		assert_eq!(Cut::in_note(&[], 0, 0, 300), None, "no cuts, no speech to time");
	}

	/// Which of [`speech_of`]'s cuts `samples` hold, in order.
	fn cuts_in(samples: &[f32]) -> Vec<usize> {
		let mut held: Vec<usize> = Vec::new();
		for sample in samples {
			let n = (0..=u8::MAX).position(|i| f32::from(i).to_bits() == sample.to_bits()).unwrap();
			if held.last() != Some(&n) {
				held.push(n);
			}
		}
		held
	}

	/// paulgsc/server#594: each run is heard from its own samples alone, so a
	/// run that ends inside an encoder window does not hear the next run's
	/// words in its own language, and Whisper's times, which count from the
	/// first sample it was handed, are moved by the run's place in the speech
	/// before they are moved to the note.
	#[test]
	fn a_run_is_heard_from_its_own_samples_and_its_words_land_where_it_sits_in_the_note() {
		let (speech, cuts) = speech_of(&[2_000, 500, 3_000, 1_500]);
		let languages = ["en", "", "ko", "en"];
		let Planned::Runs(runs) = plan(&speech, &cuts, later(), &CancellationToken::new(), |samples| {
			Some((String::from(languages[which_cut(samples)]), 0.9))
		}) else {
			panic!("no runs");
		};
		let heard: Vec<Vec<usize>> = runs.iter().map(|run| cuts_in(run.samples(&speech).unwrap())).collect();
		assert_eq!(heard, [vec![0, 1], vec![2], vec![3]], "each run's cuts, and none of the next run's");
		for run in &runs {
			assert_eq!(run.samples(&speech).unwrap().len(), run.len, "the whole run, to its last sample");
		}
		// speech_of cuts each from twice its place in the speech: the Korean
		// run is cut 2, from 2.5 s of the speech and 5.0 s of the note.
		let (english, korean, last) = (&runs[0], &runs[1], &runs[2]);
		assert_eq!(korean.in_note(&cuts, 100, 400), Some((5_100, 5_400)), "100 ms into the run, not into the speech");
		assert_eq!(korean.in_note(&cuts, 2_900, 3_500), Some((7_900, 8_000)), "held to the run's last cut");
		assert_eq!(english.in_note(&cuts, 2_100, 2_300), Some((4_100, 4_300)), "the half-second cut, from 4.0 s");
		assert_eq!(last.in_note(&cuts, 0, 250), Some((11_000, 11_250)));
		assert_eq!(last.in_note(&cuts, -40, 100), Some((11_000, 11_100)), "never before the run");

		// A note heard in one language is one run, the whole speech: nothing
		// past it to leak, and its times are the speech's own.
		let Planned::Runs(one) = plan(&speech, &cuts, later(), &CancellationToken::new(), |_| Some((String::from("en"), 0.9))) else {
			panic!("no runs");
		};
		assert_eq!(one.len(), 1);
		assert_eq!(one[0].samples(&speech), Some(&speech[..]));
		assert_eq!(one[0].in_note(&cuts, 2_100, 2_300), Cut::in_note(&cuts, 0, 2_100, 2_300));
	}

	/// The run's place is added back in samples, not milliseconds: a run
	/// starting half a millisecond into one (sample 24 008, 1 500.5 ms) has
	/// its first word at its own cut's start, where 1 500 ms would put it in
	/// the cut before.
	#[test]
	fn a_runs_place_in_the_speech_is_added_back_to_the_sample() {
		let cuts = [
			Cut {
				speech_at: 0,
				note_at: 0,
				len: 24_008,
			},
			Cut {
				speech_at: 24_008,
				note_at: 48_000,
				len: 32_000,
			},
		];
		let run = Run {
			language: String::from("ko"),
			p: 0.9,
			at: 24_008,
			len: 32_000,
		};
		assert_eq!(run.in_note(&cuts, 0, 1_000), Some((3_000, 4_000)));
		assert_eq!(Cut::in_note(&cuts, 24_000, 0, 1_000), Some((1_500, 1_500)), "what a millisecond offset would say");
	}
}
