use crate::config::Config;
use hearandspeak::asr::{Asr, Parked};
use hearandspeak::tts::{Tts, Voice};
use hearandspeak::{Pool, Weights};
use soapbox_proto::{ReplyId, TurnId};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};

pub use hearandspeak::tts::SAMPLE_RATE as TTS_RATE;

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
    let weights = Weights { dir: cfg.weights_dir.clone(), url: hearandspeak::weights::REPO_URL.into() };
    let voice = Voice::builtin(&cfg.voice).ok_or_else(|| anyhow::anyhow!("unknown voice {}", cfg.voice))?;
    let (asr_tx, asr_rx) = channel();
    let (ready_tx, ready_rx) = channel();
    let w = weights.clone();
    // Pool::new pins its calling thread and threads spawned from a pinned thread inherit the mask, so the pool is
    // built on the ASR thread and everything else is spawned from here.
    std::thread::Builder::new().name("asr".into()).spawn(move || {
        let pool = Pool::new(0);
        match Asr::new(&w, pool.clone()) {
            Ok(asr) => {
                let _ = ready_tx.send(Ok(pool));
                asr_loop(asr, asr_rx);
            }
            Err(e) => drop(ready_tx.send(Err(e))),
        }
    })?;
    let pool = ready_rx.recv()??;
    let threads = pool.n;
    let tts = Tts::new(&weights, pool)?;
    let (tts_tx, tts_rx) = channel();
    std::thread::Builder::new().name("tts".into()).spawn(move || tts_loop(tts, voice, tts_rx, out))?;
    crate::log!("engines", s = format!("{:.2}", t0.elapsed().as_secs_f64()), threads = threads, voice = &cfg.voice);
    Ok(Engines { asr: asr_tx, tts: tts_tx })
}

fn asr_loop(mut asr: Asr, rx: Receiver<AsrCmd>) {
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
