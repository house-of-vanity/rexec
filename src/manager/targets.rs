use super::*;
use crate::inventory::{expand, resolve};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{atomic::AtomicU64, Mutex};
use std::time::Duration;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Sources {
    pub expression: String,
    pub picked: Vec<Host>,
    pub excluded: HashSet<Host>,
}

#[derive(Clone)]
pub(super) struct Candidate {
    pub host: Host,
    pub expression: bool,
    pub picked: bool,
    pub listed: bool,
}

impl Candidate {
    pub fn origin(&self) -> &'static str {
        match (self.expression, self.picked) {
            (true, true) => "expr + known",
            (true, false) => "expression",
            _ => "known hosts",
        }
    }
}

pub(super) type Discovery = Result<Vec<Candidate>, String>;

type DnsCache = Arc<Mutex<HashMap<String, (Instant, Option<IpAddr>)>>>;

#[derive(Default)]
pub(super) struct Lookup {
    version: Arc<AtomicU64>,
    due: Option<Instant>,
    cache: DnsCache,
    pub entries: Vec<Candidate>,
    pub error: Option<String>,
    pub pending: bool,
}

impl Lookup {
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    pub fn refresh(&mut self, typing: bool) {
        self.version.fetch_add(1, Ordering::AcqRel);
        self.due = Some(
            Instant::now()
                + if typing {
                    Duration::from_millis(200)
                } else {
                    Duration::ZERO
                },
        );
        self.pending = true;
    }

    fn dispatch(&mut self, sources: &Sources, draft: Option<&str>, tx: &SyncSender<Msg>) {
        if !self.due.is_some_and(|t| t <= Instant::now()) {
            return;
        }
        self.due = None;
        let generation = self.version();
        let version = self.version.clone();
        let mut sources = sources.clone();
        if let Some(expression) = draft.filter(|&s| s != sources.expression) {
            expression.clone_into(&mut sources.expression);
            sources.excluded.clear();
        }
        let cache = self.cache.clone();
        let tx = tx.clone();
        rayon::spawn(move || {
            let current = || version.load(Ordering::Acquire) == generation;
            let mut candidates = Vec::new();
            let mut seen = HashSet::new();
            let picks: HashSet<_> = sources.picked.iter().cloned().collect();
            for expr in sources.expression.split_whitespace() {
                let result = expand(
                    expr,
                    |host| {
                        if seen.insert(host.clone()) {
                            let picked = picks.contains(&host);
                            candidates.push(Candidate {
                                picked,
                                listed: picked || !sources.excluded.contains(&host),
                                host,
                                expression: true,
                            });
                        }
                    },
                    current,
                );
                if !current() {
                    return;
                }
                if let Err(e) = result {
                    let _ = tx.send(Msg::Discovery(generation, Err(e.to_owned())));
                    return;
                }
            }
            for host in sources.picked {
                if seen.insert(host.clone()) {
                    candidates.push(Candidate {
                        host,
                        expression: false,
                        picked: true,
                        listed: true,
                    });
                }
            }
            let mut lookups = HashMap::<String, Vec<usize>>::new();
            {
                let mut cache = cache.lock().unwrap();
                cache.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(30));
                for (i, c) in candidates.iter_mut().enumerate() {
                    if let Some((_, ip)) = cache.get(&c.host.name) {
                        c.host.ip = *ip;
                    } else {
                        lookups.entry(c.host.name.clone()).or_default().push(i);
                    }
                }
            }
            let answers: Vec<_> = lookups
                .into_par_iter()
                .filter_map(|(name, indices)| {
                    if !current() {
                        return None;
                    }
                    let ip = resolve(&name);
                    cache.lock().unwrap().insert(name, (Instant::now(), ip));
                    Some((indices, ip))
                })
                .collect();
            if current() {
                for (indices, ip) in answers {
                    for i in indices {
                        candidates[i].host.ip = ip;
                    }
                }
                let _ = tx.send(Msg::Discovery(generation, Ok(candidates)));
            }
        });
    }
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.version.fetch_add(1, Ordering::AcqRel);
    }
}

impl App {
    pub(super) fn dispatch_lookup(&mut self) {
        let draft = self.editor.as_ref().and_then(FieldEdit::expression);
        self.lookup.dispatch(&self.cfg.targets, draft, &self.tx);
    }

    pub(super) fn sync_rows(&mut self) {
        if !std::mem::take(&mut self.inventory_dirty) {
            return;
        }
        let selected = self.rows.get(self.selected).map(|r| r.host.clone());
        let first = self.rows.get(self.top).map(|r| r.host.clone());
        let offset = self.selected.saturating_sub(self.top);
        let old_order: Vec<_> = self.rows.iter().map(|r| r.host.clone()).collect();
        self.parked
            .extend(self.rows.drain(..).map(|r| (r.host.clone(), r)));
        for candidate in &self.lookup.entries {
            if !candidate.listed || candidate.host.ip.is_none() {
                continue;
            }
            let mut row = self.parked.remove(&candidate.host).unwrap_or_else(|| {
                self.stamp += 1;
                Row::new(candidate.host.clone(), self.stamp)
            });
            row.host.ip = candidate.host.ip;
            row.origin = candidate.origin();
            row.listed = true;
            self.rows.push(row);
        }
        // Keep live sessions reachable until their workers finish, including pending prompts.
        for host in old_order {
            if self.parked.get(&host).is_some_and(|r| r.phase.active()) {
                let mut row = self.parked.remove(&host).unwrap();
                row.listed = false;
                self.rows.push(row);
            }
        }
        if !self.lookup.pending && self.expression_draft().is_none() {
            self.parked.clear();
        } else {
            self.parked.retain(|_, row| row.phase != Phase::Idle);
        }
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| Some(&r.host) == selected.as_ref())
        {
            self.selected = i;
        } else {
            self.selected = self.selected.min(self.rows.len().saturating_sub(1));
            self.log_view = false;
        }
        self.top = self
            .rows
            .iter()
            .position(|r| Some(&r.host) == first.as_ref())
            .unwrap_or_else(|| self.selected.saturating_sub(offset));
    }

    pub fn discovery(&mut self, event: Discovery) {
        self.lookup.pending = false;
        match event {
            Ok(entries) => {
                self.lookup.entries = entries;
                self.lookup.error = None;
                self.inventory_dirty = true;
                self.sync_rows();
            }
            Err(error) => {
                if self.expression_draft().is_none() {
                    self.notice.clone_from(&error);
                }
                self.lookup.error = Some(error);
            }
        }
    }
}
