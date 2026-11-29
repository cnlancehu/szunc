use std::time::Duration;

use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at};

use crate::update::Progress;

const INTERVAL: Duration = Duration::from_millis(200);

pub(in crate::update) type ProgressCallback<'a> =
    dyn FnMut(Progress) + Send + 'a;

pub(super) struct DownloadProgress<'a> {
    report: &'a mut ProgressCallback<'a>,
    ticks: Interval,
    total: Option<u64>,
    last_sample: (Instant, u64),
}

impl<'a> DownloadProgress<'a> {
    pub(super) fn new(
        report: &'a mut ProgressCallback<'a>,
        received: u64,
        total: Option<u64>,
    ) -> Self {
        let now = Instant::now();
        let mut ticks = interval_at(now + INTERVAL, INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut progress = Self {
            report,
            ticks,
            total,
            last_sample: (now, received),
        };
        progress.emit(received, None);
        progress
    }

    pub(super) fn finish(mut self, received: u64) {
        self.emit(received, None);
    }

    pub(super) async fn tick(&mut self, received: u64) {
        self.ticks.tick().await;
        let now = Instant::now();
        let (last, before) = self.last_sample;
        let rate = (received - before) as f64 / (now - last).as_secs_f64();
        self.last_sample = (now, received);
        self.emit(received, Some(rate as u64));
    }

    fn emit(&mut self, received: u64, bytes_per_second: Option<u64>) {
        (self.report)(Progress::Downloading {
            received,
            total: self.total,
            bytes_per_second,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn resumed_bytes_are_excluded_from_the_speed_sample() {
        let mut frames = Vec::new();
        let mut report = |progress| frames.push(progress);
        let mut progress = DownloadProgress::new(&mut report, 100, Some(300));
        progress.tick(150).await;
        progress.finish(300);

        assert!(matches!(
            frames.as_slice(),
            [
                Progress::Downloading {
                    received: 100,
                    bytes_per_second: None,
                    ..
                },
                Progress::Downloading {
                    received: 150,
                    total: Some(300),
                    bytes_per_second: Some(250)
                },
                Progress::Downloading {
                    received: 300,
                    bytes_per_second: None,
                    ..
                },
            ]
        ));
    }
}
