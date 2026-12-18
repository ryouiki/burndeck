//! Cross-process admission shared by the rail and one-shot diagnostics.
use super::*;
use burndeck_collect::util;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
struct Attempts {
    fingerprint: u64,
    last: Option<EpochSecs>,
    unofficial: Option<EpochSecs>,
    unofficial_after: EpochSecs,
    retry_at: EpochSecs,
    backoff: i64,
}

impl Attempts {
    fn merge(&self, slot: &mut Schedule, a: &AccountConfig, minutes: u32, now: EpochSecs) {
        if let Some(last) = self.last.filter(|t| *t <= now) {
            slot.earliest = slot
                .earliest
                .max(last.saturating_add(minimum_gap(a.provider)));
        }
        if let Some(last) = self.unofficial.filter(|t| *t <= now) {
            slot.unofficial_after = slot
                .unofficial_after
                .max(self.unofficial_after)
                .max(last.saturating_add(i64::from(minutes) * MINUTE));
        }
        slot.due = slot.due.max(slot.earliest);
        if a.source == SourcePref::Unofficial {
            slot.due = slot.due.max(slot.unofficial_after);
        }
        if self.backoff > 0 {
            slot.backoff = slot.backoff.max(self.backoff);
            slot.due = slot.due.max(self.retry_at);
        }
    }
}

pub(super) struct Reservation {
    _guard: fs::File,
    path: PathBuf,
    attempts: Attempts,
}

fn path(ctx: &Ctx, id: &str) -> PathBuf {
    ctx.data_dir
        .join("attempts")
        .join(store::state_file_name(id))
}

fn storage_error(_: impl std::fmt::Debug) -> FetchError {
    FetchError::unknown("cannot reserve poll interval")
}

impl Reservation {
    pub(super) fn restore(
        ctx: &Ctx,
        a: &AccountConfig,
        slot: &mut Schedule,
        minutes: u32,
        now: EpochSecs,
    ) {
        if let Ok(Some(record)) = store::read_json::<Attempts>(&path(ctx, &a.id)) {
            if Some(record.fingerprint) == slot.fingerprint {
                record.merge(slot, a, minutes, now);
            }
        }
    }

    /// Hold an OS lock across the attempt so a second process cannot race
    /// either the reservation or the 429 update. Contenders fail quickly.
    pub(super) fn begin(
        ctx: &Ctx,
        a: &AccountConfig,
        slot: &mut Schedule,
        minutes: u32,
        force: bool,
        diagnostic: bool,
    ) -> Result<(Self, AccountConfig), FetchError> {
        let path = path(ctx, &a.id);
        let guard = util::file_lock(&path.with_extension("lock"), Duration::from_millis(100))
            .map_err(storage_error)?;
        let fingerprint = ctx.fingerprint(a);
        if slot.fingerprint.is_some_and(|old| old != fingerprint) {
            return Err(FetchError::unknown("account path changed"));
        }
        let mut attempts = store::read_json::<Attempts>(&path)
            .map_err(storage_error)?
            .filter(|r| r.fingerprint == fingerprint)
            .unwrap_or(Attempts {
                fingerprint,
                ..Default::default()
            });
        let now = ctx.now;
        attempts.merge(slot, a, minutes, now);
        let mut selected = a.clone();
        selected.poll_minutes = Some(minutes);
        if !force {
            if now < attempts.retry_at || (!diagnostic && now < slot.earliest) {
                return Err(FetchError::rate_limited("poll cooldown"));
            }
            if now < slot.unofficial_after {
                match a.source {
                    SourcePref::Unofficial => {
                        return Err(FetchError::rate_limited("poll cooldown"))
                    }
                    SourcePref::OfficialThenUnofficial => selected.source = SourcePref::Official,
                    SourcePref::Official => {}
                }
            }
        }
        attempts.last = Some(now);
        if selected.source.allows(SourceKind::Unofficial) {
            attempts.unofficial = Some(now);
            attempts.unofficial_after = now.saturating_add(i64::from(minutes) * MINUTE);
        }
        store::write_json_atomic(&path, &attempts).map_err(storage_error)?;
        Ok((
            Self {
                _guard: guard,
                path,
                attempts,
            },
            selected,
        ))
    }

    pub(super) fn finish(mut self, slot: &Schedule) -> Result<(), FetchError> {
        self.attempts.backoff = slot.backoff;
        self.attempts.retry_at = if slot.backoff > 0 { slot.due } else { 0 };
        store::write_json_atomic(&self.path, &self.attempts).map_err(storage_error)
    }
}
