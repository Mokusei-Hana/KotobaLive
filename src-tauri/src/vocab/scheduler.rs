use chrono::{DateTime, Local, TimeZone, Utc};
use rs_fsrs::{Card as FsrsCard, Parameters as FsrsParameters, Rating as FsrsRating, SchedulingInfo, FSRS};

use crate::vocab::models::{
    ReviewIntervalPreviews, ReviewRating, ReviewRatingPreview, VocabItem, VocabState,
};

const MS_PER_MINUTE: i64 = 60_000;
const MS_PER_HOUR: i64 = 3_600_000;
const MS_PER_DAY: i64 = 86_400_000;

/// Computed FSRS review transition ready to be persisted atomically into SQLite.
#[derive(Debug, Clone)]
pub struct ScheduledReview {
    pub rating: ReviewRating,
    pub state_before: VocabState,
    pub state_after: VocabState,
    pub stability_before: f64,
    pub stability_after: f64,
    pub difficulty_before: f64,
    pub difficulty_after: f64,
    pub due_at: i64,
    pub reps: i32,
    pub lapses: i32,
    pub scheduled_days: f64,
    pub elapsed_days: f64,
    pub reviewed_at: i64,
}

/// Wrapper around the open-source `rs-fsrs` scheduler crate (FSRS-5 default parameters).
#[derive(Debug, Clone)]
pub struct FsrsScheduler {
    engine: FSRS,
}

impl Default for FsrsScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl FsrsScheduler {
    pub fn new() -> Self {
        let params = FsrsParameters {
            request_retention: 0.9,
            enable_short_term: true,
            enable_fuzz: false,
            ..FsrsParameters::default()
        };
        Self {
            engine: FSRS::new(params),
        }
    }

    /// Computes all 4 rating interval previews (`again`, `hard`, `good`, `easy`) at `now_ms`.
    pub fn preview_item(&self, item: &VocabItem, now_ms: i64) -> ReviewIntervalPreviews {
        let now = millis_to_utc(now_ms);
        let card = vocab_to_fsrs_card(item, now);
        let record_log = self.engine.repeat(card, now);

        ReviewIntervalPreviews {
            again: preview_from_info(record_log.get(&FsrsRating::Again), now_ms),
            hard: preview_from_info(record_log.get(&FsrsRating::Hard), now_ms),
            good: preview_from_info(record_log.get(&FsrsRating::Good), now_ms),
            easy: preview_from_info(record_log.get(&FsrsRating::Easy), now_ms),
        }
    }

    /// Computes the next FSRS card state and review log record for `rating` at `now_ms`.
    pub fn schedule_review(
        &self,
        item: &VocabItem,
        rating: ReviewRating,
        now_ms: i64,
    ) -> ScheduledReview {
        let now = millis_to_utc(now_ms);
        let card = vocab_to_fsrs_card(item, now);
        let info = self.engine.next(card, now, rating.to_fsrs());

        let due_at = info.card.due.timestamp_millis();
        let interval_ms = (due_at - now_ms).max(0);
        let scheduled_days = if info.card.scheduled_days > 0 {
            info.card.scheduled_days as f64
        } else {
            interval_ms as f64 / MS_PER_DAY as f64
        };

        let elapsed_days = if item.state == VocabState::New {
            0.0
        } else {
            item.last_review_at
                .map(|last| ((now_ms - last).max(0) as f64) / MS_PER_DAY as f64)
                .unwrap_or(0.0)
        };

        ScheduledReview {
            rating,
            state_before: item.state,
            state_after: VocabState::from_fsrs(info.card.state),
            stability_before: item.stability,
            stability_after: info.card.stability,
            difficulty_before: item.difficulty,
            difficulty_after: info.card.difficulty,
            due_at,
            reps: info.card.reps,
            lapses: info.card.lapses,
            scheduled_days,
            elapsed_days,
            reviewed_at: now_ms,
        }
    }
}

fn vocab_to_fsrs_card(item: &VocabItem, now: DateTime<Utc>) -> FsrsCard {
    let raw_last_review = item
        .last_review_at
        .map(millis_to_utc)
        .unwrap_or_else(|| millis_to_utc(item.created_at));
    // Guard against system clock moving backwards so elapsed_days is never negative.
    let last_review = if raw_last_review > now {
        now
    } else {
        raw_last_review
    };

    let due = millis_to_utc(item.due_at);
    let scheduled_days = item
        .last_review_at
        .map(|last| ((item.due_at - last).max(0)) / MS_PER_DAY)
        .unwrap_or(0);

    FsrsCard {
        due,
        stability: item.stability,
        difficulty: item.difficulty,
        elapsed_days: 0,
        scheduled_days,
        reps: item.reps,
        lapses: item.lapses,
        state: item.state.to_fsrs(),
        last_review,
    }
}

fn preview_from_info(info: Option<&SchedulingInfo>, now_ms: i64) -> ReviewRatingPreview {
    let Some(info) = info else {
        return ReviewRatingPreview {
            due_at: now_ms,
            interval_ms: 0,
            scheduled_days: 0.0,
            label: "现在".to_string(),
        };
    };

    let due_at = info.card.due.timestamp_millis();
    let interval_ms = (due_at - now_ms).max(0);
    let scheduled_days = if info.card.scheduled_days > 0 {
        info.card.scheduled_days as f64
    } else {
        interval_ms as f64 / MS_PER_DAY as f64
    };

    ReviewRatingPreview {
        due_at,
        interval_ms,
        scheduled_days,
        label: format_interval_label(interval_ms),
    }
}

pub fn millis_to_utc(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
}

/// Returns the Unix timestamp (ms) for the earliest valid instant of the local calendar day
/// containing `now_ms`, safely handling midnight DST spring-forward transitions.
pub fn start_of_local_day_ms_for(now_ms: i64) -> i64 {
    let local_now = millis_to_utc(now_ms).with_timezone(&Local);
    let today = local_now.date_naive();

    // Probe 00:00:00 first; if midnight does not exist due to a DST spring-forward gap,
    // advance in 1-minute steps up to 3 hours to find the first valid local instant of `today`.
    for minute_offset in 0..=180u32 {
        let hour = minute_offset / 60;
        let min = minute_offset % 60;
        if let Some(naive) = today.and_hms_opt(hour, min, 0) {
            if let Some(dt) = Local.from_local_datetime(&naive).earliest() {
                return dt.timestamp_millis();
            }
        }
    }
    now_ms
}

/// Returns the Unix timestamp (ms) for 00:00:00 of the current local day.
pub fn start_of_local_day_ms() -> i64 {
    start_of_local_day_ms_for(Utc::now().timestamp_millis())
}

/// Formats a scheduled review interval into a concise Chinese button label.
pub fn format_interval_label(interval_ms: i64) -> String {
    let ms = interval_ms.max(0);
    if ms < MS_PER_MINUTE {
        return "< 1 分钟".to_string();
    }
    if ms < MS_PER_HOUR {
        let mins = (ms as f64 / MS_PER_MINUTE as f64).round() as i64;
        return format!("{mins} 分钟");
    }
    if ms < MS_PER_DAY {
        let hours = (ms as f64 / MS_PER_HOUR as f64).round() as i64;
        return format!("{hours} 小时");
    }
    let days = ms as f64 / MS_PER_DAY as f64;
    if days < 30.0 {
        return format!("{} 天", days.round() as i64);
    }
    if days < 365.0 {
        let months = days / 30.0;
        return format_compact_decimal(months, "个月");
    }
    let years = days / 365.0;
    format_compact_decimal(years, "年")
}

fn format_compact_decimal(value: f64, unit: &str) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded.fract()).abs() < f64::EPSILON {
        format!("{} {unit}", rounded as i64)
    } else {
        format!("{rounded:.1} {unit}")
    }
}
