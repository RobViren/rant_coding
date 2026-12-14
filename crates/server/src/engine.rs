use crate::config::Config;
use cohearme::{Model, Parked};
use soapbox_proto::{ReplyId, TurnId};
use speako::{Tts, Voice, Weights};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};

pub use speako::SAMPLE_RATE as TTS_RATE;

pub enum AsrCmd {
    Push { turn: TurnId, rate: u32, pcm: Vec<f32> },
    Finish { turn: TurnId, done: oneshot::Sender<String> },
    Drop { turn: TurnId },
}

pub struct TtsJob {
    pub reply: ReplyId,
    pub text: String,
}

pub enum TtsOut {
    Chunk { reply: ReplyId, index: u32, pcm: Vec<f32> },
    Done { reply: ReplyId, chunks: u32 },
}

#[derive(Clone)]
pub struct Engines {
    pub asr: Sender<AsrCmd>,
    pub tts: Sender<TtsJob>,
}

pub fn start(cfg: &Config, out: mpsc::UnboundedSender<TtsOut>) -> anyhow::Result<Engines> {
    let t0 = Instant::now();
    let weights = Weights::at(cfg.weights_dir.clone());
    let voice = Voice::builtin(&cfg.voice).ok_or_else(|| anyhow::anyhow!("unknown voice {}", cfg.voice))?;
    // Pool::new pins its calling thread to one core, so each pool is built on the engine thread that uses it and
    // the caller keeps its full CPU mask.
    let (asr_tx, asr_rx) = channel();
    let (asr_ready, asr_up) = channel();
    std::thread::Builder::new().name("asr".into()).spawn(move || {
        let pool = cohearme::Pool::new(0);
        let threads = pool.n;
        match Model::new(pool) {
            Ok(model) => {
                let _ = asr_ready.send(Ok(threads));
                asr_loop(model, asr_rx);
            }
            Err(e) => drop(asr_ready.send(Err(e))),
        }
    })?;
    let (tts_tx, tts_rx) = channel();
    let (tts_ready, tts_up) = channel();
    std::thread::Builder::new().name("tts".into()).spawn(move || {
        let pool = speako::Pool::new(0);
        let threads = pool.n;
        match Tts::new(&weights, pool) {
            Ok(tts) => {
                let _ = tts_ready.send(Ok(threads));
                tts_loop(tts, voice, tts_rx, out);
            }
            Err(e) => drop(tts_ready.send(Err(e))),
        }
    })?;
    let asr_threads = asr_up.recv()??;
    let tts_threads = tts_up.recv()??;
    crate::log!(
        "engines",
        s = format!("{:.2}", t0.elapsed().as_secs_f64()),
        asr_threads = asr_threads,
        tts_threads = tts_threads,
        voice = &cfg.voice
    );
    Ok(Engines { asr: asr_tx, tts: tts_tx })
}

fn asr_loop(mut asr: Model, rx: Receiver<AsrCmd>) {
    let mut open: HashMap<TurnId, (Parked, Vec<String>)> = HashMap::new();
    for cmd in rx {
        match cmd {
            AsrCmd::Push { turn, rate, pcm } => {
                let (p, mut text) = open.remove(&turn).unwrap_or_else(|| (asr.stream(rate).park(), Vec::new()));
                let mut s = asr.resume(p);
                text.extend(s.push(&pcm).into_iter().map(|seg| seg.text));
                open.insert(turn, (s.park(), text));
            }
            AsrCmd::Finish { turn, done } => {
                let text = open.remove(&turn).map_or_else(String::new, |(p, mut text)| {
                    text.extend(asr.resume(p).finish().into_iter().map(|seg| seg.text));
                    text.join(" ")
                });
                let _ = done.send(text);
            }
            AsrCmd::Drop { turn } => drop(open.remove(&turn)),
        }
    }
}

fn tts_loop(tts: Tts, voice: Voice, rx: Receiver<TtsJob>, out: mpsc::UnboundedSender<TtsOut>) {
    for job in rx {
        let mut index = 0;
        for chunk in tts.speak(&job.text, &voice, 1.0) {
            if out.send(TtsOut::Chunk { reply: job.reply, index, pcm: louder(chunk) }).is_err() {
                return;
            }
            index += 1;
        }
        let _ = out.send(TtsOut::Done { reply: job.reply, chunks: index });
    }
}

/// Kokoro lands near -26 LUFS: a fixed +10 dB toward -16 LUFS with a soft knee limiter above -1 dBFS.
fn louder(mut pcm: Vec<f32>) -> Vec<f32> {
    const KNEE: f32 = 0.89;
    for x in &mut pcm {
        let y = *x * 3.16;
        *x = if y.abs() <= KNEE {
            y
        } else {
            y.signum() * (KNEE + (1.0 - KNEE) * ((y.abs() - KNEE) / (1.0 - KNEE)).tanh())
        };
    }
    pcm
}
