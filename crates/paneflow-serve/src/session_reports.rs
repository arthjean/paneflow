use std::collections::VecDeque;

use serde_json::{Map, Value};

use crate::event_log::{MAX_FOLLOWER_BACKLOG_BYTES, RING_CAPACITY};
use crate::layout_authority::SessionPlaces;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SessionReport {
    pub kind: String,
    pub session: String,
    pub data: Map<String, Value>,
}

pub(crate) struct PlacedReport {
    pub report: SessionReport,
    pub place: Option<(u64, u64)>,
}

#[derive(Default)]
pub(crate) struct HeldReports {
    waiting: VecDeque<(usize, SessionReport)>,
    bytes: usize,
}

impl HeldReports {
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    pub fn settle(
        &mut self,
        fresh: Vec<SessionReport>,
        places: &SessionPlaces,
    ) -> Vec<PlacedReport> {
        let mut ready = Vec::new();
        let held = std::mem::take(&mut self.waiting)
            .into_iter()
            .map(|(bytes, report)| (Some(bytes), report));
        self.bytes = 0;
        for (measured, report) in held.chain(fresh.into_iter().map(|report| (None, report))) {
            let place = places.shown.get(&report.session).copied();
            if place.is_some() || !places.awaited.contains(&report.session) {
                ready.push(PlacedReport { report, place });
                continue;
            }
            let bytes = measured.unwrap_or_else(|| encoded_len(&report.data));
            self.bytes += bytes;
            self.waiting.push_back((bytes, report));
        }
        while self.waiting.len() > RING_CAPACITY || self.bytes > MAX_FOLLOWER_BACKLOG_BYTES {
            let Some((bytes, report)) = self.waiting.pop_front() else {
                break;
            };
            self.bytes -= bytes;
            ready.push(PlacedReport {
                report,
                place: None,
            });
        }
        ready
    }
}

fn encoded_len(data: &Map<String, Value>) -> usize {
    serde_json::to_string(data).map_or(0, |encoded| encoded.len())
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use serde_json::json;

    use super::*;

    fn report(order: usize, text: &str) -> SessionReport {
        SessionReport {
            kind: "agent.projection".to_string(),
            session: "starting".to_string(),
            data: json!({"order": order, "text": text})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        }
    }

    fn awaited() -> SessionPlaces {
        SessionPlaces {
            shown: HashMap::new(),
            awaited: HashSet::from(["starting".to_string()]),
        }
    }

    fn shown() -> SessionPlaces {
        SessionPlaces {
            shown: HashMap::from([("starting".to_string(), (1, 2))]),
            awaited: HashSet::new(),
        }
    }

    fn orders(reports: &[PlacedReport]) -> Vec<(u64, Option<(u64, u64)>)> {
        reports
            .iter()
            .map(|placed| {
                (
                    placed.report.data["order"].as_u64().unwrap_or_default(),
                    placed.place,
                )
            })
            .collect()
    }

    #[test]
    fn a_program_that_reports_too_often_while_it_waits_loses_the_place_of_its_oldest_reports_only()
    {
        let mut held = HeldReports::default();
        let burst = (0..RING_CAPACITY + 2)
            .map(|order| report(order, ""))
            .collect();
        assert_eq!(
            orders(&held.settle(burst, &awaited())),
            [(0, None), (1, None)]
        );
        let placed = orders(&held.settle(Vec::new(), &shown()));
        assert_eq!(placed.len(), RING_CAPACITY);
        assert_eq!(placed[0], (2, Some((1, 2))));
        assert!(held.is_empty());
    }

    #[test]
    fn the_held_reports_stay_within_the_bytes_one_follower_may_hold() {
        let mut held = HeldReports::default();
        let half = "x".repeat(MAX_FOLLOWER_BACKLOG_BYTES / 2);
        assert!(held.settle(vec![report(0, &half)], &awaited()).is_empty());
        assert_eq!(
            orders(&held.settle(vec![report(1, &half)], &awaited())),
            [(0, None)]
        );
        assert_eq!(
            orders(&held.settle(Vec::new(), &shown())),
            [(1, Some((1, 2)))]
        );
    }
}
