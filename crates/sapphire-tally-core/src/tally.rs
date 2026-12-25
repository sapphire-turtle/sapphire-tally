//! The facade over one data directory: open, create, read, update, list,
//! and the heatmap.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use grain_id::GrainId;
use jiff::Timestamp;
use jiff::civil::Date;

use crate::error::{Error, Result};
use crate::model::{
    Activity, ActivityUpdate, Color, HeatmapBucket, Stamp, StampUpdate, Target, Unit,
};
use crate::store;

/// A data directory's root, holding `stamps/` and `activities/` flat.
#[derive(Debug, Clone)]
pub struct Tally {
    pub root: PathBuf,
}

impl Tally {
    /// Open a data directory, creating `stamps/` and `activities/` if missing.
    pub fn open(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(root.join("stamps"))?;
        std::fs::create_dir_all(root.join("activities"))?;
        Ok(Self { root })
    }

    /// Create an activity under a new grain-id.
    pub fn create_activity(
        &self,
        title: &str,
        unit: Option<Unit>,
        target: Option<Target>,
        color: Option<Color>,
        description: Option<String>,
    ) -> Result<Activity> {
        let activity = Activity {
            id: GrainId::random(),
            title: title.to_string(),
            unit,
            target,
            color,
            description: description.as_deref().and_then(store::normalize_text),
        };
        store::create_activity(&self.root, &activity)?;
        Ok(activity)
    }

    /// One activity, or [`Error::ActivityNotFound`].
    pub fn get_activity(&self, id: GrainId) -> Result<Activity> {
        if !self.exists_activity(id) {
            return Err(Error::ActivityNotFound(id.to_string()));
        }
        store::read_activity(&self.root, id)
    }

    /// Change an activity's fields, keeping the ones `update` leaves `None`.
    pub fn update_activity(&self, id: GrainId, update: ActivityUpdate) -> Result<Activity> {
        let mut activity = self.get_activity(id)?;
        if let Some(title) = update.title {
            activity.title = title;
        }
        if let Some(unit) = update.unit {
            activity.unit = unit;
        }
        if let Some(target) = update.target {
            activity.target = target;
        }
        if let Some(color) = update.color {
            activity.color = color;
        }
        if let Some(description) = update.description {
            activity.description = store::normalize_text(&description);
        }
        store::replace_activity(&self.root, &activity)?;
        Ok(activity)
    }

    /// Delete an activity. One that still has stamps is refused with
    /// [`Error::ActivityHasStamps`] unless `with_stamps` is set, which deletes
    /// those stamps too. Returns the stamps deleted.
    ///
    /// Stamps that cannot be read are not counted: an unreadable file says
    /// nothing about which activity it was for, and is left alone.
    pub fn delete_activity(&self, id: GrainId, with_stamps: bool) -> Result<Vec<Stamp>> {
        if !self.exists_activity(id) {
            return Err(Error::ActivityNotFound(id.to_string()));
        }
        let stamps = self.list_stamps(Some(id), None, None)?;
        if !stamps.is_empty() && !with_stamps {
            return Err(Error::ActivityHasStamps {
                activity: id.to_string(),
                stamps: stamps.len(),
            });
        }
        for stamp in &stamps {
            store::remove(&store::stamp_path(&self.root, stamp.id))?;
        }
        store::remove(&store::activity_path(&self.root, id))?;
        Ok(stamps)
    }

    /// Every activity, by title (Unicode code point order). An unreadable
    /// file is skipped with a warning.
    pub fn list_activities(&self) -> Result<Vec<Activity>> {
        let mut out = Vec::new();
        for id in record_ids(&self.root.join("activities"))? {
            match store::read_activity(&self.root, id) {
                Ok(a) => out.push(a),
                Err(e) => tracing::warn!(%id, "skipping unreadable activity: {e}"),
            }
        }
        out.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(out)
    }

    /// Add a stamp. Without a timestamp, the current local time is used.
    pub fn add_stamp(
        &self,
        activity: GrainId,
        timestamp: Option<Timestamp>,
        comment: Option<String>,
    ) -> Result<Stamp> {
        if !self.exists_activity(activity) {
            return Err(Error::ActivityNotFound(activity.to_string()));
        }
        let stamp = Stamp {
            id: GrainId::random(),
            activity,
            timestamp: timestamp.unwrap_or_else(crate::time::now),
            comment: comment.as_deref().and_then(store::normalize_text),
        };
        store::create_stamp(&self.root, &stamp)?;
        Ok(stamp)
    }

    /// One stamp, or [`Error::StampNotFound`].
    pub fn get_stamp(&self, id: GrainId) -> Result<Stamp> {
        if !store::stamp_path(&self.root, id).exists() {
            return Err(Error::StampNotFound(id.to_string()));
        }
        store::read_stamp(&self.root, id)
    }

    /// Change a stamp's fields, keeping the ones `update` leaves `None`. A
    /// new activity must exist.
    pub fn update_stamp(&self, id: GrainId, update: StampUpdate) -> Result<Stamp> {
        let mut stamp = self.get_stamp(id)?;
        if let Some(activity) = update.activity {
            if !self.exists_activity(activity) {
                return Err(Error::ActivityNotFound(activity.to_string()));
            }
            stamp.activity = activity;
        }
        if let Some(timestamp) = update.timestamp {
            stamp.timestamp = timestamp;
        }
        if let Some(comment) = update.comment {
            stamp.comment = store::normalize_text(&comment);
        }
        store::replace_stamp(&self.root, &stamp)?;
        Ok(stamp)
    }

    /// Delete a stamp, returning it as it was.
    pub fn delete_stamp(&self, id: GrainId) -> Result<Stamp> {
        let stamp = self.get_stamp(id)?;
        store::remove(&store::stamp_path(&self.root, id))?;
        Ok(stamp)
    }

    /// Stamps, filtered by activity and an inclusive date range (each stamp's
    /// date in this host's time zone), by timestamp.
    pub fn list_stamps(
        &self,
        activity: Option<GrainId>,
        from: Option<Date>,
        to: Option<Date>,
    ) -> Result<Vec<Stamp>> {
        let mut out = Vec::new();
        for id in record_ids(&self.root.join("stamps"))? {
            let stamp = match store::read_stamp(&self.root, id) {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(%id, "skipping unreadable stamp: {e}");
                    continue;
                }
            };
            if !self.exists_activity(stamp.activity) {
                tracing::warn!(stamp = %stamp.id, activity = %stamp.activity, "orphan stamp skipped");
                continue;
            }
            if activity.is_some_and(|a| stamp.activity != a) {
                continue;
            }
            let day = crate::time::local_date(stamp.timestamp);
            if from.is_some_and(|f| day < f) || to.is_some_and(|t| day > t) {
                continue;
            }
            out.push(stamp);
        }
        out.sort_by_key(|a| a.timestamp);
        Ok(out)
    }

    /// Count the stamps in the period per bucket of each activity's unit.
    /// Empty buckets are left out.
    pub fn heatmap(
        &self,
        activity: Option<GrainId>,
        from: Option<Date>,
        to: Option<Date>,
    ) -> Result<Vec<HeatmapBucket>> {
        let units: BTreeMap<GrainId, Unit> = self
            .list_activities()?
            .into_iter()
            .filter(|a| activity.is_none_or(|id| a.id == id))
            .map(|a| (a.id, a.unit.unwrap_or_default()))
            .collect();

        let mut buckets: BTreeMap<(String, String), u64> = BTreeMap::new();
        for s in self.list_stamps(activity, from, to)? {
            let day = crate::time::local_date(s.timestamp);
            let unit = units.get(&s.activity).copied().unwrap_or_default();
            let period = match unit {
                Unit::Day => day.strftime("%Y-%m-%d").to_string(),
                Unit::Week => format!(
                    "{}-W{:02}",
                    day.iso_week_date().year(),
                    day.iso_week_date().week()
                ),
                Unit::Month => day.strftime("%Y-%m").to_string(),
            };
            *buckets.entry((s.activity.to_string(), period)).or_insert(0) += 1;
        }

        let mut out: Vec<HeatmapBucket> = buckets
            .into_iter()
            .map(|((activity, period), count)| HeatmapBucket {
                activity: activity.parse().expect("bucket key round-trips"),
                period,
                count,
            })
            .collect();
        out.sort_by(|a, b| {
            a.activity
                .to_string()
                .cmp(&b.activity.to_string())
                .then(a.period.cmp(&b.period))
        });
        Ok(out)
    }

    fn exists_activity(&self, id: GrainId) -> bool {
        store::activity_path(&self.root, id).exists()
    }
}

/// The ids of the record files in `dir`: `<grain-id>.md`. Other files are
/// ignored, and a `.md` whose name is not a grain-id is skipped with a
/// warning.
///
/// A directory that is not there is empty, not an [`Error::Io`]: the layout is
/// created by [`Tally::open`], but a directory taken from elsewhere — a
/// workspace synced onto this one, a copy of another machine's — can be
/// missing `stamps/` or `activities/` entirely, and every record in it is then
/// absent rather than unreadable.
fn record_ids(dir: &Path) -> Result<Vec<GrainId>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some(store::EXTENSION) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        match stem.parse::<GrainId>() {
            Ok(id) => ids.push(id),
            Err(_) => {
                tracing::warn!(path = %path.display(), "skipping file with invalid grain-id name")
            }
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Bound;

    fn tally() -> (tempfile::TempDir, Tally) {
        let dir = tempfile::tempdir().unwrap();
        let t = Tally::open(dir.path().to_path_buf()).unwrap();
        (dir, t)
    }

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    /// A wall-clock time in the host's time zone. Tests about which day or
    /// week a stamp falls in use it, so they hold wherever they run.
    fn wall(s: &str) -> Timestamp {
        crate::time::from_local(s.parse().unwrap()).unwrap()
    }

    #[test]
    fn open_creates_both_directories() {
        let (dir, _) = tally();
        assert!(dir.path().join("stamps").is_dir());
        assert!(dir.path().join("activities").is_dir());
    }

    #[test]
    fn create_then_list_activities_sorted_by_title() {
        let (_dir, t) = tally();
        let b = t.create_activity("筋トレ", None, None, None, None).unwrap();
        let a = t
            .create_activity("タピオカミルクティー", Some(Unit::Week), None, None, None)
            .unwrap();
        let list = t.list_activities().unwrap();
        // "タピオカ..." (U+30BF…) < "筋トレ" (U+7B4B…): code point order puts it first
        assert_eq!(list[0].title, "タピオカミルクティー");
        assert_eq!(list[0].id, a.id);
        assert_eq!(list[0].unit, Some(Unit::Week));
        assert_eq!(list[1].title, "筋トレ");
        assert_eq!(list[1].id, b.id);
    }

    #[test]
    fn add_stamp_without_timestamp_uses_now_and_roundtrips() {
        let (_dir, t) = tally();
        let a = t.create_activity("筋トレ", None, None, None, None).unwrap();
        let s = t.add_stamp(a.id, None, Some("30回".into())).unwrap();
        assert_eq!(s.activity, a.id);
        assert!(s.timestamp.as_second() > 0);
        let listed = t.list_stamps(None, None, None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, s.id);
        assert_eq!(listed[0].comment.as_deref(), Some("30回"));
    }

    #[test]
    fn stamp_on_unknown_activity_fails() {
        let (_dir, t) = tally();
        let id: GrainId = "012atvw".parse().unwrap();
        let e = t
            .add_stamp(id, Some(ts("2026-09-05T09:12:00+09:00")), None)
            .unwrap_err();
        assert!(matches!(e, Error::ActivityNotFound(_)));
    }

    #[test]
    fn orphan_and_broken_stamps_are_skipped_with_warn() {
        let (dir, t) = tally();
        // An orphan: its activity does not exist.
        std::fs::write(
            dir.path().join("stamps/0000001.md"),
            "---\nid: '0000001'\nactivity: zzzzzzz\ntimestamp: 2026-09-05T09:12:00+09:00\n---\n",
        )
        .unwrap();
        // No front matter at all, and front matter that is not YAML.
        std::fs::write(dir.path().join("stamps/0000002.md"), "just text").unwrap();
        std::fs::write(dir.path().join("stamps/0000003.md"), "---\n: [\n---\n").unwrap();
        assert!(t.list_stamps(None, None, None).unwrap().is_empty());
    }

    #[test]
    fn stamps_filter_by_activity_and_date_range_and_sort_by_timestamp() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        let b = t.create_activity("筋トレ", None, None, None, None).unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-02T10:00:00")), None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-04T10:00:00")), None)
            .unwrap();
        t.add_stamp(b.id, Some(wall("2026-09-03T10:00:00")), None)
            .unwrap();

        let all = t.list_stamps(None, None, None).unwrap();
        assert_eq!(all.len(), 3);
        assert!(all[0].timestamp < all[1].timestamp && all[1].timestamp < all[2].timestamp);

        let only_a = t.list_stamps(Some(a.id), None, None).unwrap();
        assert_eq!(only_a.len(), 2);

        let (from, to) = (jiff::civil::date(2026, 9, 3), jiff::civil::date(2026, 9, 5));
        let windowed = t.list_stamps(None, Some(from), Some(to)).unwrap();
        assert_eq!(windowed.len(), 2);
    }

    #[test]
    fn updates_keep_the_fields_they_leave_out() {
        let (_dir, t) = tally();
        let a = t
            .create_activity(
                "筋トレ",
                Some(Unit::Week),
                None,
                None,
                Some("腕立て".into()),
            )
            .unwrap();
        let a2 = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    title: Some("筋トレ（朝）".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(a2.unit, Some(Unit::Week));
        assert_eq!(a2.description.as_deref(), Some("腕立て"));
        assert_eq!(t.get_activity(a.id).unwrap(), a2);

        let cleared = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    description: Some("  ".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(cleared.description, None);

        let s = t
            .add_stamp(
                a.id,
                Some(ts("2026-09-05T09:12:00+09:00")),
                Some("30回".into()),
            )
            .unwrap();
        let s2 = t
            .update_stamp(
                s.id,
                StampUpdate {
                    timestamp: Some(ts("2026-09-06T07:00:00+09:00")),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(s2.comment.as_deref(), Some("30回"));
        assert_eq!(t.get_stamp(s.id).unwrap(), s2);
    }

    #[test]
    fn a_stamp_cannot_move_to_an_unknown_activity() {
        let (_dir, t) = tally();
        let a = t.create_activity("筋トレ", None, None, None, None).unwrap();
        let s = t.add_stamp(a.id, None, None).unwrap();
        let err = t
            .update_stamp(
                s.id,
                StampUpdate {
                    activity: Some("zzzzzzz".parse().unwrap()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, Error::ActivityNotFound(_)), "{err}");
        assert!(matches!(
            t.get_stamp("zzzzzzz".parse().unwrap()).unwrap_err(),
            Error::StampNotFound(_)
        ));
    }

    #[test]
    fn deleting_a_stamp_removes_its_file() {
        let (dir, t) = tally();
        let a = t.create_activity("筋トレ", None, None, None, None).unwrap();
        let s = t.add_stamp(a.id, None, None).unwrap();
        assert_eq!(t.delete_stamp(s.id).unwrap(), s);
        assert!(!store::stamp_path(dir.path(), s.id).exists());
        assert!(matches!(
            t.delete_stamp(s.id).unwrap_err(),
            Error::StampNotFound(_)
        ));
    }

    #[test]
    fn an_activity_with_stamps_is_deleted_only_with_them() {
        let (dir, t) = tally();
        let a = t.create_activity("筋トレ", None, None, None, None).unwrap();
        let other = t.create_activity("読書", None, None, None, None).unwrap();
        t.add_stamp(a.id, None, None).unwrap();
        t.add_stamp(a.id, None, None).unwrap();
        let kept = t.add_stamp(other.id, None, None).unwrap();

        let err = t.delete_activity(a.id, false).unwrap_err();
        assert!(
            matches!(err, Error::ActivityHasStamps { stamps: 2, .. }),
            "{err}"
        );
        assert!(store::activity_path(dir.path(), a.id).exists());

        assert_eq!(t.delete_activity(a.id, true).unwrap().len(), 2);
        assert!(!store::activity_path(dir.path(), a.id).exists());
        let left = t.list_stamps(None, None, None).unwrap();
        assert_eq!(left, vec![kept]);

        // An activity without stamps needs no flag.
        assert!(t.delete_activity(other.id, false).is_err());
        let empty = t.create_activity("空", None, None, None, None).unwrap();
        assert!(t.delete_activity(empty.id, false).unwrap().is_empty());
    }

    #[test]
    fn heatmap_counts_per_day_by_default() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-02T09:00:00")), None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-02T21:00:00")), None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-03T09:00:00")), None)
            .unwrap();
        let buckets = t.heatmap(None, None, None).unwrap();
        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].period, "2026-09-02");
        assert_eq!(buckets[0].count, 2);
        assert_eq!(buckets[1].period, "2026-09-03");
    }

    #[test]
    fn a_stamp_counts_on_the_host_day_not_the_day_it_was_written_in() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        // Late on 2 September at UTC-12, which is already 3 September in UTC
        // and in Japan: the written offset must not pick the day.
        let stamp = ts("2026-09-02T23:30:00-12:00");
        t.add_stamp(a.id, Some(stamp), None).unwrap();
        let host_day = stamp.to_zoned_datetime(jiff::tz::TimeZone::system()).date();

        let buckets = t.heatmap(None, None, None).unwrap();
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].period, host_day.to_string());
        let on_host_day = t.list_stamps(None, Some(host_day), Some(host_day)).unwrap();
        assert_eq!(on_host_day.len(), 1);
    }

    #[test]
    fn heatmap_groups_by_week_and_month_per_activity_unit() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("週一習慣", Some(Unit::Week), None, None, None)
            .unwrap();
        // Two stamps inside 2026-W36 (2026-08-31 to 09-06).
        t.add_stamp(a.id, Some(wall("2026-09-01T09:00:00")), None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-05T09:00:00")), None)
            .unwrap();
        let m = t
            .create_activity("月一習慣", Some(Unit::Month), None, None, None)
            .unwrap();
        t.add_stamp(m.id, Some(wall("2026-09-15T09:00:00")), None)
            .unwrap();

        let buckets = t.heatmap(None, None, None).unwrap();
        let week = buckets.iter().find(|b| b.activity == a.id).unwrap();
        assert_eq!(week.period, "2026-W36");
        assert_eq!(week.count, 2);
        let month = buckets.iter().find(|b| b.activity == m.id).unwrap();
        assert_eq!(month.period, "2026-09");
        assert_eq!(month.count, 1);
    }

    #[test]
    fn a_target_writes_reads_back_and_survives_an_update() {
        let (dir, t) = tally();
        let a = t
            .create_activity(
                "タピオカミルクティー",
                None,
                Some(Target {
                    times: 3,
                    bound: Bound::Below,
                }),
                None,
                None,
            )
            .unwrap();
        let text = std::fs::read_to_string(store::activity_path(dir.path(), a.id)).unwrap();
        assert!(text.contains("bound: below"), "{text}");
        assert_eq!(
            t.get_activity(a.id).unwrap().target,
            Some(a.target.unwrap())
        );
        let b = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    title: Some("ハーモニカ".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(b.target, a.target, "an update leaving target out keeps it");
        let c = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    target: Some(None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(c.target, None);
    }

    #[test]
    fn an_activity_without_a_target_writes_no_target_key() {
        let (dir, t) = tally();
        let a = t.create_activity("筋トレ", None, None, None, None).unwrap();
        let text = std::fs::read_to_string(store::activity_path(dir.path(), a.id)).unwrap();
        assert!(!text.contains("target"), "{text}");
        assert_eq!(t.get_activity(a.id).unwrap().target, None);
    }

    #[test]
    fn unit_is_set_kept_and_cleared() {
        let (d, t) = tally();
        let a = t
            .create_activity("ハーモニカ", Some(Unit::Week), None, None, None)
            .unwrap();
        let renamed = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    title: Some("ハーモニカ（朝）".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            renamed.unit,
            Some(Unit::Week),
            "an update leaving unit out keeps it"
        );
        let changed = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    unit: Some(Some(Unit::Month)),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(changed.unit, Some(Unit::Month));
        let cleared = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    unit: Some(None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(cleared.unit, None);
        let text = std::fs::read_to_string(store::activity_path(d.path(), a.id)).unwrap();
        assert!(!text.contains("unit"), "{text}");
    }

    #[test]
    fn color_is_set_kept_and_cleared() {
        let (d, t) = tally();
        let green = Color::Swatch(crate::model::Swatch::Green);
        let a = t
            .create_activity("筋トレ", None, None, Some(green), None)
            .unwrap();
        let renamed = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    title: Some("筋トレ（朝）".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(renamed.color, Some(green));
        assert_eq!(t.get_activity(a.id).unwrap().color, Some(green));
        let cleared = t
            .update_activity(
                a.id,
                ActivityUpdate {
                    color: Some(None),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(cleared.color, None);
        let text = std::fs::read_to_string(store::activity_path(d.path(), a.id)).unwrap();
        assert!(!text.contains("color"), "{text}");
    }

    #[test]
    fn a_missing_records_directory_reads_as_no_records() {
        let (dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-02T10:00:00")), None)
            .unwrap();
        assert_eq!(t.list_stamps(None, None, None).unwrap().len(), 1);
        assert_eq!(t.heatmap(None, None, None).unwrap().len(), 1);

        // A workspace synced from elsewhere, or copied by hand, can be missing
        // a records directory altogether. That is no records, not an IO error.
        std::fs::remove_dir_all(dir.path().join("stamps")).unwrap();
        assert!(t.list_stamps(None, None, None).unwrap().is_empty());
        assert!(t.heatmap(None, None, None).unwrap().is_empty());

        std::fs::remove_dir_all(dir.path().join("activities")).unwrap();
        assert!(t.list_activities().unwrap().is_empty());
        assert!(t.heatmap(None, None, None).unwrap().is_empty());
    }

    #[test]
    fn heatmap_honours_the_date_window() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        // One stamp inside the window, one on each side of it.
        t.add_stamp(a.id, Some(wall("2026-09-02T09:00:00")), None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-04T09:00:00")), None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-06T09:00:00")), None)
            .unwrap();

        let from = jiff::civil::date(2026, 9, 3);
        let to = jiff::civil::date(2026, 9, 5);
        let buckets = t.heatmap(None, Some(from), Some(to)).unwrap();
        // The window holds three days and only the 4th has a stamp.
        assert_eq!(buckets.len(), 1, "{buckets:?}");
        assert_eq!(buckets[0].period, "2026-09-04");
        assert_eq!(buckets[0].count, 1);

        // A window with no stamps yields no buckets, not a zero-count one.
        // A year past the stamped dates: a window with nothing in it.
        let none = t
            .heatmap(
                None,
                Some(jiff::civil::date(2027, 9, 3)),
                Some(jiff::civil::date(2027, 9, 5)),
            )
            .unwrap();
        assert!(none.is_empty(), "{none:?}");
    }

    #[test]
    fn heatmap_scopes_to_one_activity_and_leaves_the_others_out() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        // A week unit, so the two activities bucket in different period shapes
        // and the scoped result cannot be mistaken for the unscoped one.
        let b = t
            .create_activity("筋トレ", Some(Unit::Week), None, None, None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-02T09:00:00")), None)
            .unwrap();
        t.add_stamp(b.id, Some(wall("2026-09-02T09:00:00")), None)
            .unwrap();

        // Unfiltered, both activities have a bucket, in their own unit's shape.
        let both = t.heatmap(None, None, None).unwrap();
        assert_eq!(both.len(), 2, "{both:?}");
        assert!(
            both.iter()
                .any(|b| b.activity == a.id && b.period == "2026-09-02")
        );
        assert!(
            both.iter()
                .any(|x| x.activity == b.id && x.period == "2026-W36")
        );

        // Scoped, only the named activity's bucket is there.
        let only_a = t.heatmap(Some(a.id), None, None).unwrap();
        assert_eq!(only_a.len(), 1, "{only_a:?}");
        assert_eq!(only_a[0].activity, a.id);
        assert_eq!(only_a[0].period, "2026-09-02");
        assert_eq!(only_a[0].count, 1);
    }

    #[test]
    fn a_stamp_on_a_deleted_activity_stops_counting() {
        let (_dir, t) = tally();
        let a = t
            .create_activity("タピオカ", None, None, None, None)
            .unwrap();
        t.add_stamp(a.id, Some(wall("2026-09-02T09:00:00")), None)
            .unwrap();
        assert_eq!(t.heatmap(None, None, None).unwrap().len(), 1);

        // Deleting the activity with its stamps empties the heatmap too.
        t.delete_activity(a.id, true).unwrap();
        assert!(t.heatmap(None, None, None).unwrap().is_empty());
    }
}
