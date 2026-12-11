//! The two forms — a stamp and an activity — as plain data, and what they
//! turn into.
//!
//! Kept free of egui so the rules are testable. The server checks everything
//! again; these checks only let the window say what is wrong before sending.

use grain_id::GrainId;
use jiff::Timestamp;
use sapphire_tally_core::{Activity, Bound, Color, Stamp, Target, Unit, time};
use sapphire_tally_mcp::methods::{
    ActivityAddParams, ActivityUpdateParams, StampAddParams, StampUpdateParams,
};

/// How the form shows and reads a stamp's time: minutes, in this host's time
/// zone. A full RFC 3339 timestamp is accepted too.
pub const TIME_FORMAT: &str = "%Y-%m-%d %H:%M";

/// `timestamp` as the form shows it.
pub fn shown(timestamp: Timestamp) -> String {
    time::local(timestamp).strftime(TIME_FORMAT).to_string()
}

pub const UNITS: [Unit; 3] = [Unit::Day, Unit::Week, Unit::Month];
pub const BOUNDS: [Bound; 2] = [Bound::Above, Bound::Below];

pub fn bound_name(bound: Bound) -> &'static str {
    bound.name()
}

pub fn unit_name(unit: Unit) -> &'static str {
    match unit {
        Unit::Day => "day",
        Unit::Week => "week",
        Unit::Month => "month",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StampForm {
    pub activity: Option<GrainId>,
    /// [`TIME_FORMAT`], or RFC 3339.
    pub when: String,
    pub comment: String,
    /// The stamp's time as stored, kept when `when` is left as shown: the
    /// form shows minutes, and saving a comment must not drop the seconds.
    original: Option<Timestamp>,
}

impl StampForm {
    /// An empty form for a new stamp at `now`.
    pub fn new(activity: Option<GrainId>, now: Timestamp) -> StampForm {
        StampForm {
            activity,
            when: shown(now),
            comment: String::new(),
            original: None,
        }
    }

    /// A form holding `stamp`, to change it.
    pub fn edit(stamp: &Stamp) -> StampForm {
        StampForm {
            activity: Some(stamp.activity),
            when: shown(stamp.timestamp),
            comment: stamp.comment.clone().unwrap_or_default(),
            original: Some(stamp.timestamp),
        }
    }

    /// The time in the form: [`TIME_FORMAT`] or RFC 3339, a time without an
    /// offset in this host's time zone.
    pub fn timestamp(&self) -> Result<Timestamp, String> {
        let text = self.when.trim();
        if let Some(original) = self.original
            && text == shown(original)
        {
            return Ok(original);
        }
        time::parse(text)
            .map_err(|_| format!("the time must look like 2026-09-05 09:12, got `{text}`"))
    }

    fn activity(&self) -> Result<GrainId, String> {
        self.activity
            .ok_or_else(|| "choose the activity this stamp is for".to_owned())
    }

    pub fn to_add_params(&self) -> Result<StampAddParams, String> {
        Ok(StampAddParams {
            activity: self.activity()?.to_string(),
            timestamp: Some(time::format(self.timestamp()?)),
            comment: Some(self.comment.clone()),
        })
    }

    /// Every field, so an emptied comment is removed.
    pub fn to_update_params(&self, id: GrainId) -> Result<StampUpdateParams, String> {
        Ok(StampUpdateParams {
            id: id.to_string(),
            activity: Some(self.activity()?.to_string()),
            timestamp: Some(time::format(self.timestamp()?)),
            comment: Some(self.comment.clone()),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActivityForm {
    pub title: String,
    /// The period the count is measured and drawn in. `Unit::Day` is the
    /// default; an update sends it back as an empty unit, which removes it.
    pub unit: Unit,
    /// The target count, empty when the activity is only counted.
    pub times: String,
    pub bound: Bound,
    /// `None` is drawn in the colour the title hashes to, and never written.
    pub color: Option<Color>,
    pub description: String,
}

impl ActivityForm {
    /// A form holding `activity`, to change it.
    pub fn edit(activity: &Activity) -> ActivityForm {
        ActivityForm {
            title: activity.title.clone(),
            unit: activity.unit.unwrap_or_default(),
            times: activity
                .target
                .map(|t| t.times.to_string())
                .unwrap_or_default(),
            bound: activity.target.map(|t| t.bound).unwrap_or_default(),
            color: activity.color,
            description: activity.description.clone().unwrap_or_default(),
        }
    }

    fn title(&self) -> Result<String, String> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err("an activity needs a title".to_owned());
        }
        Ok(title.to_owned())
    }

    pub fn target(&self) -> Result<Option<Target>, String> {
        let times = self.times.trim();
        if times.is_empty() {
            return Ok(None);
        }
        let times = times
            .parse::<u32>()
            .map_err(|_| format!("the times must be a whole number, got `{times}`"))?;
        Ok(Some(Target {
            times,
            bound: self.bound,
        }))
    }

    pub fn to_add_params(&self) -> Result<ActivityAddParams, String> {
        Ok(ActivityAddParams {
            title: self.title()?,
            unit: Some(unit_name(self.unit).to_owned()),
            target: self.target()?.map(|t| t.to_string()),
            color: self.color.map(|c| c.to_string()),
            description: Some(self.description.clone()),
        })
    }

    /// Every field, so an emptied target or description is removed, and a
    /// unit set back to the default is removed.
    pub fn to_update_params(&self, id: GrainId) -> Result<ActivityUpdateParams, String> {
        Ok(ActivityUpdateParams {
            id: id.to_string(),
            title: Some(self.title()?),
            unit: Some(self.unit_param()),
            target: Some(self.target()?.map(|t| t.to_string()).unwrap_or_default()),
            // Every field, so a colour set back to the default is removed.
            color: Some(self.color.map(|c| c.to_string()).unwrap_or_default()),
            description: Some(self.description.clone()),
        })
    }

    /// The unit as an update sends it: empty when the form is on the default,
    /// which the server reads as removing the unit — an activity stored
    /// without a unit key stays without one across saves.
    fn unit_param(&self) -> String {
        if self.unit == Unit::default() {
            String::new()
        } else {
            unit_name(self.unit).to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use sapphire_tally_core::Swatch;

    use super::*;

    fn ts(s: &str) -> Timestamp {
        time::parse(s).unwrap()
    }

    fn id(s: &str) -> GrainId {
        s.parse().unwrap()
    }

    #[test]
    fn a_new_stamp_reads_its_time_in_the_local_time_zone() {
        let mut form = StampForm::new(Some(id("012atvw")), ts("2026-09-05T09:12:34"));
        assert_eq!(form.when, "2026-09-05 09:12");
        form.when = "2026-09-04 21:00".into();
        let p = form.to_add_params().unwrap();
        let want = time::format(ts("2026-09-04T21:00:00"));
        assert_eq!(p.timestamp.as_deref(), Some(want.as_str()));
        assert_eq!(p.activity, "012atvw");
    }

    #[test]
    fn an_unchanged_time_keeps_its_seconds() {
        let stamp = Stamp {
            id: id("012atvx"),
            activity: id("012atvw"),
            timestamp: ts("2026-09-05T09:12:34.5+02:00"),
            comment: Some("old".into()),
        };
        let mut form = StampForm::edit(&stamp);
        form.comment.clear();
        let p = form.to_update_params(stamp.id).unwrap();
        assert_eq!(p.timestamp, Some(time::format(stamp.timestamp)));
        assert_eq!(p.comment.as_deref(), Some(""));

        // A changed time is read in this host's time zone.
        form.when = "2026-09-05 10:00".into();
        assert_eq!(form.timestamp().unwrap(), ts("2026-09-05T10:00:00"));
    }

    #[test]
    fn a_bad_time_or_no_activity_is_said_before_sending() {
        let mut form = StampForm::new(None, ts("2026-09-05T09:12:00+09:00"));
        assert!(form.to_add_params().unwrap_err().contains("activity"));
        form.activity = Some(id("012atvw"));
        form.when = "yesterday".into();
        assert!(form.to_add_params().unwrap_err().contains("yesterday"));
        form.when = "2026-09-05T01:02:03Z".into();
        assert!(form.to_add_params().is_ok());
    }

    #[test]
    fn an_activity_needs_a_title() {
        let mut form = ActivityForm {
            title: "  ".into(),
            ..ActivityForm::default()
        };
        assert!(form.to_add_params().is_err());
        form.title = " 筋トレ ".into();
        form.unit = Unit::Week;
        let p = form.to_add_params().unwrap();
        assert_eq!(p.title, "筋トレ");
        assert_eq!(p.unit.as_deref(), Some("week"));
    }

    #[test]
    fn an_updated_unit_set_back_to_day_is_sent_as_empty() {
        // An update sends every field, and an empty unit removes it, so an
        // activity without a unit key (the default, day) stays without one
        // across saves; a new activity still names its unit.
        let form = ActivityForm {
            title: "タピオカ".into(),
            ..ActivityForm::default()
        };
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .unit
                .as_deref(),
            Some("")
        );
        assert_eq!(form.to_add_params().unwrap().unit.as_deref(), Some("day"));

        let form = ActivityForm {
            title: "タピオカ".into(),
            unit: Unit::Week,
            ..ActivityForm::default()
        };
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .unit
                .as_deref(),
            Some("week")
        );
        assert_eq!(form.to_add_params().unwrap().unit.as_deref(), Some("week"));
    }

    #[test]
    fn the_activity_form_reads_its_target_back() {
        let mut form = ActivityForm {
            title: "タピオカ".into(),
            times: " 3 ".into(),
            bound: Bound::Below,
            ..Default::default()
        };
        assert_eq!(
            form.to_add_params().unwrap().target.as_deref(),
            Some("3-below")
        );
        form.bound = Bound::Above;
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .target
                .as_deref(),
            Some("3-above")
        );
        form.times.clear();
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .target
                .as_deref(),
            Some(""),
            "an emptied target removes it"
        );
        form.times = "often".into();
        assert!(
            form.to_update_params(id("012atvw"))
                .unwrap_err()
                .contains("often")
        );
    }

    #[test]
    fn editing_an_activity_reads_its_target_or_defaults() {
        let mut activity = Activity {
            id: id("012atvw"),
            title: "タピオカ".into(),
            unit: None,
            target: Some("3-below".parse().unwrap()),
            color: None,
            description: None,
        };
        let form = ActivityForm::edit(&activity);
        assert_eq!(form.times, "3");
        assert_eq!(form.bound, Bound::Below);
        assert_eq!(
            form.to_update_params(activity.id)
                .unwrap()
                .target
                .as_deref(),
            Some("3-below")
        );

        activity.target = None;
        let form = ActivityForm::edit(&activity);
        assert_eq!(form.times, "");
        assert_eq!(form.bound, Bound::Above);
        assert_eq!(form.to_add_params().unwrap().target, None);
        assert_eq!(
            form.to_update_params(activity.id)
                .unwrap()
                .target
                .as_deref(),
            Some("")
        );
    }

    #[test]
    fn target_count_accepts_u32_and_rejects_invalid_values() {
        let mut form = ActivityForm {
            title: "筋トレ".into(),
            ..Default::default()
        };
        form.times = "   ".into();
        assert_eq!(form.to_add_params().unwrap().target, None);
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .target
                .as_deref(),
            Some("")
        );
        for value in ["0", "4294967295"] {
            form.times = value.into();
            assert_eq!(
                form.to_add_params().unwrap().target.as_deref(),
                Some(format!("{value}-above").as_str())
            );
        }
        for value in ["-1", "3.5", "4294967296"] {
            form.times = value.into();
            assert!(form.to_add_params().unwrap_err().contains(value));
            assert!(
                form.to_update_params(id("012atvw"))
                    .unwrap_err()
                    .contains(value)
            );
        }
    }

    #[test]
    fn activity_form_sends_its_colour() {
        let mut form = ActivityForm {
            title: "筋トレ".into(),
            ..ActivityForm::default()
        };
        assert_eq!(form.to_add_params().unwrap().color, None);
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .color
                .as_deref(),
            Some("")
        );
        form.color = Some(Color::Swatch(Swatch::Green));
        assert_eq!(
            form.to_add_params().unwrap().color.as_deref(),
            Some("green")
        );
        assert_eq!(
            form.to_update_params(id("012atvw"))
                .unwrap()
                .color
                .as_deref(),
            Some("green")
        );
    }
}
