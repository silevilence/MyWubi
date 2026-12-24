//! Persistent, in-memory replay queues. No sample, model or context is written
//! to a profile. The ranks, deadline, filtering and fallback are production code.
use super::{
    IndexedModel, Lexicon, ModelSelection, Network, Result, ScoreRequest, Unavailable, Worker,
};
use core_engine::{
    assistance::{
        fusion::{Answer, Evidence, Lane, Round},
        PredictionResponse, ProposalResponse, RequestKey, PROTOCOL_VERSION,
    },
    personal::PredictionMode,
    Config,
};
use std::{
    sync::{mpsc, Arc},
    time::Duration,
};

pub fn plan(method: &str, budget: u16, model: bool) -> Option<Config> {
    use PredictionMode::*;
    let (mode, general) = match method {
        "fusion" => (Some(Both), true),
        "no-general" => (Some(Both), false),
        "no-neural" => (Some(Ngram), true),
        "no-ngram" => (Some(Neural), true),
        "general" => (None, true),
        "only-ngram" => (Some(Ngram), false),
        "only-neural" => (Some(Neural), false),
        _ => return None,
    };
    let mut config = Config::default();
    config.personal.predict = mode.is_some();
    config.personal.prediction_mode = mode.unwrap_or_default();
    config.prediction.enabled = true;
    config.prediction.wait_ms = budget;
    config.prediction.display_limit = 3;
    // The actual package has already been validated by the model worker.
    config.prediction.model = (general && model).then(|| ModelSelection {
        id: "replay".into(),
        version: "v1".into(),
    });
    Some(config)
}

struct Job {
    key: RequestKey,
    left: String,
    right: String,
    done: mpsc::Sender<Answer>,
}
type Inbox = mpsc::Sender<Job>;

fn start(
    lane: Lane,
    predict: impl Fn(&str, &str) -> (Vec<String>, Evidence) + Send + 'static,
) -> Inbox {
    let (sender, receiver) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        for job in receiver {
            let (words, evidence) = predict(&job.left, &job.right);
            let result = Ok(PredictionResponse::Proposed(ProposalResponse {
                protocol: PROTOCOL_VERSION,
                key: job.key,
                words,
            }));
            let _ = job.done.send(Answer {
                lane,
                result,
                evidence,
            });
        }
    });
    sender
}

pub struct Replay<'a> {
    config: &'a Config,
    worker: Option<&'a Worker>,
    lexicon: &'a Lexicon,
    ngram: Option<Inbox>,
    neural: Option<Inbox>,
}

pub struct Trial {
    pub words: Vec<String>,
    pub timeout: bool,
    pub submitted: bool,
}
impl<'a> Replay<'a> {
    pub fn new(
        config: &'a Config,
        worker: Option<&'a Worker>,
        lexicon: &'a Lexicon,
        index: Option<Arc<IndexedModel>>,
        network: Option<Arc<Network>>,
    ) -> Self {
        let ngram = index.map(|index| {
            start(Lane::Ngram, move |left, right| {
                index.predict_with_evidence(left, right, 0)
            })
        });
        let neural = network.map(|net| {
            start(Lane::Neural, move |left, right| {
                net.predict_with_evidence(left, right, 0)
            })
        });
        Self {
            config,
            worker,
            lexicon,
            ngram,
            neural,
        }
    }

    pub fn run(&self, request: &ScoreRequest, right: &str) -> Result<Trial> {
        let mut submitted = false;
        let mut round = Round::new(self.config);
        let (done, replies) = mpsc::channel();
        let mut answers = Vec::new();
        for &lane in round.pending() {
            let inbox = match lane {
                Lane::Ngram => &self.ngram,
                Lane::Neural => &self.neural,
                Lane::General => continue,
                Lane::Dictionary => unreachable!(),
            };
            if let Some(inbox) = inbox {
                inbox
                    .send(Job {
                        key: request.key,
                        left: request.prefix.clone(),
                        right: right.into(),
                        done: done.clone(),
                    })
                    .map_err(|_| "replay worker stopped")?;
            } else {
                answers.push(Answer::failed(lane, Unavailable::MissingModel));
            }
        }
        let report = loop {
            answers.extend(replies.try_iter());
            if let Some(result) = self
                .worker
                .filter(|_| submitted)
                .and_then(|w| w.take(request.key))
            {
                answers.push(Answer {
                    lane: Lane::General,
                    result,
                    evidence: Evidence::default(),
                });
            }
            if let Some(report) = round.advance(
                std::mem::take(&mut answers),
                None,
                request,
                self.config,
                Some(right),
                Some(self.lexicon),
            ) {
                break report;
            }
            if !submitted && round.pending().contains(&Lane::General) {
                self.worker
                    .ok_or("general model missing")?
                    .submit(request.clone())?;
                round.mark_general_started();
                submitted = true;
                continue;
            }
            // Wake immediately on personal recall. Use the same model poll
            // interval as the historical baseline.
            if let Ok(answer) = replies.recv_timeout(Duration::from_micros(200)) {
                answers.push(answer);
            }
        };
        let timeout = report
            .lanes
            .iter()
            .any(|b| b.error == Some(Unavailable::Timeout));
        if submitted
            && (timeout
                || report
                    .lanes
                    .iter()
                    .any(|b| b.lane == Lane::General && b.error == Some(Unavailable::Cancelled)))
        {
            if let Some(w) = self.worker {
                w.invalidate();
            }
        }
        let words = report.visible().map(|w| w.text.clone()).collect();
        Ok(Trial {
            words,
            timeout,
            submitted,
        })
    }
}
