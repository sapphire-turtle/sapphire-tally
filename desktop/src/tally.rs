//! The Tally tab: every activity with a year of its stamps as a heatmap, one
//! under the other; in the side pane, the stamps of the activity or the day
//! picked in one of them; and the windows that show, add, change and delete a
//! stamp or an activity.
//!
//! Everything comes from the running server's `sapphire-tally.*` methods
//! ([`TallyClient`]), so the tab shows the workspace the server has selected.
//! Calls run on the tokio runtime and come back through a channel; the view
//! itself never blocks.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use grain_id::GrainId;
use jiff::civil::Date;
use sapphire_framework::gui::theme::{self, Tint, TintPicker, Tone};
use sapphire_framework::gui::{Side, egui, tr};
use sapphire_tally_core::{Activity, Stamp, Unit};
use sapphire_tally_mcp::methods::{
    ActivityDeleteParams, ActivityDeleted, EmptyParams, IdParams, QueryParams, StampAddParams,
    names,
};

use crate::client::TallyClient;
use crate::color;
use crate::form::{self, ActivityForm, StampForm};
use crate::heatmap::{self, Grid};

/// How often the tab re-reads the data on its own, to pick up what the CLI,
/// an agent or sync wrote.
const REFRESH_EVERY: Duration = Duration::from_secs(10);

/// The heatmap's cell and the gap between cells, in points.
const CELL: f32 = 12.0;
const GAP: f32 = 3.0;
/// Room for the weekday labels left of the grid, and the month labels above.
const LABEL_W: f32 = 30.0;
const LABEL_H: f32 = 16.0;

/// What came back from the server.
enum Reply {
    /// One refresh: every activity, and the stamps in the grid's range.
    Data(Grid, Result<Data, String>),
    /// A write went through; the text is what the server answered with.
    Written(Sent, Result<String, String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    Stamp,
    Activity,
    /// The one-click "Stamp now", which has no window to close.
    QuickStamp,
    DeleteStamp,
    DeleteActivity,
}

struct Data {
    activities: Vec<Activity>,
    stamps: Vec<Stamp>,
}

/// A window showing one record, or a form for a new one.
struct Window<F> {
    /// `None` for a new record.
    id: Option<GrainId>,
    /// Showing the record (`false`) or changing it (`true`). A new record is
    /// always a form.
    editing: bool,
    form: F,
}

/// What the side pane lists the stamps of: one activity, in the grid's whole
/// range or on one day of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pick {
    activity: GrainId,
    /// `None` for the whole range.
    day: Option<Date>,
}

impl Pick {
    /// The pick after `day` is clicked in `activity`'s heatmap: that day, or
    /// back to the whole activity when it was the day picked already.
    fn day_clicked(current: Option<Pick>, activity: GrainId, day: Date) -> Pick {
        let again = current
            == Some(Pick {
                activity,
                day: Some(day),
            });
        Pick {
            activity,
            day: (!again).then_some(day),
        }
    }

    /// Its stamps among `stamps`, newest first.
    fn stamps(self, stamps: &[Stamp]) -> Vec<&Stamp> {
        let mut picked: Vec<&Stamp> = stamps
            .iter()
            .filter(|s| s.activity == self.activity)
            .filter(|s| {
                self.day
                    .is_none_or(|d| sapphire_tally_core::time::local_date(s.timestamp) == d)
            })
            .collect();
        picked.sort_by_key(|s| std::cmp::Reverse(s.timestamp));
        picked
    }
}

/// A delete waiting for the person to confirm it.
enum Confirm {
    Stamp(GrainId),
    Activity { id: GrainId, title: String },
}

pub struct TallyView {
    runtime: tokio::runtime::Handle,
    client: Arc<TallyClient>,
    repaint: Arc<dyn Fn() + Send + Sync>,
    replies: (mpsc::Sender<Reply>, mpsc::Receiver<Reply>),

    data: Option<Data>,
    /// Why the data could not be read, if the last refresh failed.
    load_error: Option<String>,
    loading: bool,
    last_refresh: Option<Instant>,
    /// The days the heatmaps cover, and the range the stamps were read for.
    grid: Grid,
    /// The activity, or the day in its heatmap, whose stamps the side pane
    /// lists.
    picked: Option<Pick>,
    /// The last write's confirmation, shown under the toolbar.
    notice: Option<String>,

    stamp_window: Option<Window<StampForm>>,
    activity_window: Option<Window<ActivityForm>>,
    confirm: Option<Confirm>,
    /// A write is on its way to the server.
    sending: bool,
    /// Why the open window's form was not sent (or was refused).
    form_error: Option<String>,
}

impl TallyView {
    pub fn new(
        runtime: tokio::runtime::Handle,
        client: TallyClient,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> TallyView {
        TallyView {
            runtime,
            client: Arc::new(client),
            repaint,
            replies: mpsc::channel(),
            data: None,
            load_error: None,
            loading: false,
            last_refresh: None,
            grid: Grid::ending(today()),
            picked: None,
            notice: None,
            stamp_window: None,
            activity_window: None,
            confirm: None,
            sending: false,
            form_error: None,
        }
    }

    /// The screen. Picking an activity or a day opens `side` on its stamps.
    pub fn ui(&mut self, ui: &mut egui::Ui, side: &mut Side) {
        self.drain_replies();
        if !self.loading
            && self
                .last_refresh
                .is_none_or(|t| t.elapsed() >= REFRESH_EVERY)
        {
            self.refresh();
        }
        // Wake up for the next automatic refresh even if nothing else happens.
        ui.ctx().request_repaint_after(REFRESH_EVERY);

        egui::Panel::top("tally_toolbar").show(ui, |ui| self.toolbar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| self.activities(ui, side));
        });

        self.stamp_window(ui.ctx());
        self.activity_window(ui.ctx());
        self.confirm_window(ui.ctx());
    }

    // ── server calls ────────────────────────────────────────────────────────

    fn refresh(&mut self) {
        self.loading = true;
        self.last_refresh = Some(Instant::now());
        let client = Arc::clone(&self.client);
        let grid = self.grid;
        self.spawn(async move {
            let data = async {
                let activities = client.read(names::ACTIVITY_LIST, EmptyParams {}).await?;
                let stamps = client
                    .read(
                        names::STAMP_LIST,
                        QueryParams {
                            activity: None,
                            from: Some(grid.start.to_string()),
                            to: Some(grid.end.to_string()),
                        },
                    )
                    .await?;
                Ok(Data { activities, stamps })
            };
            Reply::Data(grid, data.await)
        });
    }

    fn send_stamp(&mut self) {
        let Some(window) = &self.stamp_window else {
            return;
        };
        let client = Arc::clone(&self.client);
        match window.id {
            None => match window.form.to_add_params() {
                Ok(params) => {
                    self.start_sending();
                    self.spawn(async move {
                        Reply::Written(Sent::Stamp, client.call(names::STAMP_ADD, params).await)
                    });
                }
                Err(e) => self.form_error = Some(e),
            },
            Some(id) => match window.form.to_update_params(id) {
                Ok(params) => {
                    self.start_sending();
                    self.spawn(async move {
                        Reply::Written(Sent::Stamp, client.call(names::STAMP_UPDATE, params).await)
                    });
                }
                Err(e) => self.form_error = Some(e),
            },
        }
    }

    fn send_activity(&mut self) {
        let Some(window) = &self.activity_window else {
            return;
        };
        let client = Arc::clone(&self.client);
        match window.id {
            None => match window.form.to_add_params() {
                Ok(params) => {
                    self.start_sending();
                    self.spawn(async move {
                        let result = client.call(names::ACTIVITY_ADD, params).await;
                        Reply::Written(Sent::Activity, result)
                    });
                }
                Err(e) => self.form_error = Some(e),
            },
            Some(id) => match window.form.to_update_params(id) {
                Ok(params) => {
                    self.start_sending();
                    self.spawn(async move {
                        let result = client.call(names::ACTIVITY_UPDATE, params).await;
                        Reply::Written(Sent::Activity, result)
                    });
                }
                Err(e) => self.form_error = Some(e),
            },
        }
    }

    /// Delete what the confirmation names. An activity goes with its stamps:
    /// the confirmation said so.
    fn send_delete(&mut self, confirm: &Confirm) {
        let client = Arc::clone(&self.client);
        self.start_sending();
        match *confirm {
            Confirm::Stamp(id) => {
                let params = IdParams { id: id.to_string() };
                self.spawn(async move {
                    let result = client.call(names::STAMP_DELETE, params).await;
                    Reply::Written(Sent::DeleteStamp, result)
                });
            }
            Confirm::Activity { id, .. } => {
                let params = ActivityDeleteParams {
                    id: id.to_string(),
                    with_stamps: true,
                };
                self.spawn(async move {
                    let result = client.call(names::ACTIVITY_DELETE, params).await;
                    Reply::Written(Sent::DeleteActivity, result)
                });
            }
        }
    }

    /// Stamp `activity` now, without a window.
    fn stamp_now(&mut self, activity: GrainId) {
        let client = Arc::clone(&self.client);
        let params = StampAddParams {
            activity: activity.to_string(),
            timestamp: None,
            comment: None,
        };
        self.sending = true;
        self.spawn(async move {
            Reply::Written(
                Sent::QuickStamp,
                client.call(names::STAMP_ADD, params).await,
            )
        });
    }

    fn start_sending(&mut self) {
        self.sending = true;
        self.form_error = None;
    }

    fn spawn(&self, call: impl Future<Output = Reply> + Send + 'static) {
        let tx = self.replies.0.clone();
        let repaint = Arc::clone(&self.repaint);
        self.runtime.spawn(async move {
            // The receiver lives as long as the view; a send after the window
            // closed has no one to tell.
            let _ = tx.send(call.await);
            repaint();
        });
    }

    fn drain_replies(&mut self) {
        while let Ok(reply) = self.replies.1.try_recv() {
            match reply {
                // A refresh for a range the view has moved away from.
                Reply::Data(grid, _) if grid != self.grid => {}
                Reply::Data(_, Ok(data)) => {
                    if let Some(pick) = self.picked
                        && !data.activities.iter().any(|a| a.id == pick.activity)
                    {
                        self.picked = None;
                    }
                    self.data = Some(data);
                    self.load_error = None;
                    self.loading = false;
                }
                Reply::Data(_, Err(e)) => {
                    // Keep showing the last data: a server restart should not
                    // blank the window.
                    self.load_error = Some(e);
                    self.loading = false;
                }
                Reply::Written(sent, Ok(text)) => {
                    self.sending = false;
                    self.notice = Some(match sent {
                        Sent::Stamp | Sent::QuickStamp => {
                            format!("Saved {}.", describe_stamp(&text, self.data.as_ref()))
                        }
                        Sent::Activity => describe_activity(&text),
                        Sent::DeleteStamp => {
                            format!("Deleted {}.", describe_stamp(&text, self.data.as_ref()))
                        }
                        Sent::DeleteActivity => describe_deleted_activity(&text),
                    });
                    match sent {
                        Sent::Stamp => self.stamp_window = None,
                        Sent::Activity => self.activity_window = None,
                        Sent::QuickStamp => {}
                        Sent::DeleteStamp => {
                            self.confirm = None;
                            self.stamp_window = None;
                        }
                        Sent::DeleteActivity => {
                            self.confirm = None;
                            self.activity_window = None;
                        }
                    }
                    self.refresh();
                }
                Reply::Written(sent, Err(e)) => {
                    self.sending = false;
                    if sent == Sent::QuickStamp {
                        self.notice = Some(e);
                    } else {
                        // The window stays open with what was typed.
                        self.form_error = Some(e);
                    }
                }
            }
        }
    }

    // ── panels ──────────────────────────────────────────────────────────────

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let can_write = self.load_error.is_none() && self.data.is_some();
            if ui
                .add_enabled(can_write, egui::Button::new("New activity"))
                .clicked()
            {
                self.activity_window = Some(Window {
                    id: None,
                    editing: true,
                    form: ActivityForm::default(),
                });
                self.form_error = None;
            }
            if ui
                .add_enabled(!self.loading, egui::Button::new("Refresh"))
                .clicked()
            {
                self.refresh();
            }
            if self.loading || self.sending {
                ui.spinner();
            }
            ui.separator();
            self.range_bar(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                legend(ui);
            });
        });
        if let Some(e) = &self.load_error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        if let Some(text) = &self.notice {
            ui.label(text);
        }
    }

    fn range_bar(&mut self, ui: &mut egui::Ui) {
        let mut moved = None;
        if ui.button("◀").on_hover_text("A year earlier").clicked() {
            moved = Some(self.grid.end - jiff::Span::new().days(heatmap::WEEKS as i64 * 7));
        }
        let latest = self.grid.end >= today();
        if ui
            .add_enabled(!latest, egui::Button::new("▶"))
            .on_hover_text("A year later")
            .clicked()
        {
            moved = Some(
                (self.grid.end + jiff::Span::new().days(heatmap::WEEKS as i64 * 7)).min(today()),
            );
        }
        if ui
            .add_enabled(!latest, egui::Button::new("Today"))
            .clicked()
        {
            moved = Some(today());
        }
        ui.label(format!("{} – {}", self.grid.start, self.grid.end));
        if let Some(end) = moved {
            self.grid = Grid::ending(end);
            self.picked = None;
            self.refresh();
        }
    }

    /// Every activity: its name and buttons, and its heatmap.
    fn activities(&mut self, ui: &mut egui::Ui, side: &mut Side) {
        let Some(data) = &self.data else {
            ui.label("Loading…");
            return;
        };
        if data.activities.is_empty() {
            ui.add_space(8.0);
            ui.label("No activities yet. Every stamp is for one: start with New activity.");
            return;
        }
        let activities = data.activities.clone();
        for (i, activity) in activities.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            ui.push_id(activity.id.to_string(), |ui| {
                self.activity(ui, activity, side)
            });
        }
    }

    fn activity(&mut self, ui: &mut egui::Ui, activity: &Activity, side: &mut Side) {
        let Some(data) = &self.data else {
            return;
        };
        let counts = heatmap::day_counts(&data.stamps, Some(activity.id));
        let total: u32 = counts.values().sum();

        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Label::new(egui::RichText::new(&activity.title).heading())
                        .sense(egui::Sense::click()),
                )
                .on_hover_text("Show its stamps")
                .clicked()
            {
                self.picked = Some(Pick {
                    activity: activity.id,
                    day: None,
                });
                side.open();
            }
            let noun = if total == 1 { "stamp" } else { "stamps" };
            ui.weak(format!("{total} {noun}"));
            if ui
                .add_enabled(!self.sending, egui::Button::new("Stamp now"))
                .on_hover_text("Add a stamp at the current time")
                .clicked()
            {
                self.stamp_now(activity.id);
            }
            if ui
                .button("Stamp…")
                .on_hover_text("Add a stamp with a time and a comment")
                .clicked()
            {
                self.open_new_stamp(activity.id);
            }
            if ui.button("Details").clicked() {
                self.open_activity(activity);
            }
        });

        let picked_day = self
            .picked
            .filter(|p| p.activity == activity.id)
            .and_then(|p| p.day);
        let tint = color::tint_of(activity.color, &activity.title);
        if let Some(day) = heatmap_ui(ui, self.grid, &counts, picked_day, tint) {
            self.picked = Some(Pick::day_clicked(self.picked, activity.id, day));
            side.open();
        }
    }

    // ── side pane ───────────────────────────────────────────────────────────

    /// The picked activity's stamps, in the range or on the day picked, newest
    /// first; a stamp clicked opens in its window.
    pub fn side_ui(&mut self, ui: &mut egui::Ui, side: &mut Side) {
        let (Some(pick), Some(data)) = (self.picked, &self.data) else {
            ui.weak(tr!(ui, "tally-side-none"));
            return;
        };
        let title = data
            .activities
            .iter()
            .find(|a| a.id == pick.activity)
            .map_or_else(|| pick.activity.to_string(), |a| a.title.clone());
        let stamps = pick.stamps(&data.stamps);

        let mut open = None;
        let mut clear = false;
        ui.horizontal(|ui| {
            ui.heading(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button(tr!(ui, "tally-side-clear")).clicked() {
                    clear = true;
                }
            });
        });
        let period = match pick.day {
            Some(day) => tr!(ui, "tally-side-day", day = day.to_string()),
            None => tr!(
                ui,
                "tally-side-range",
                from = self.grid.start.to_string(),
                to = self.grid.end.to_string(),
            ),
        };
        ui.label(period);
        ui.weak(tr!(ui, "tally-side-count", count = stamps.len()));
        ui.separator();
        if stamps.is_empty() {
            ui.weak(tr!(ui, "tally-side-empty"));
        } else {
            let hover = tr!(ui, "tally-side-show-stamp");
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("picked_stamps")
                        .num_columns(2)
                        .striped(true)
                        .spacing([16.0, 4.0])
                        .show(ui, |ui| {
                            for stamp in stamps {
                                let when = form::shown(stamp.timestamp);
                                if ui.link(when).on_hover_text(&hover).clicked() {
                                    open = Some(stamp.clone());
                                }
                                ui.label(first_line(stamp.comment.as_deref().unwrap_or_default()));
                                ui.end_row();
                            }
                        });
                });
        }
        if clear {
            self.picked = None;
            side.close();
        }
        if let Some(stamp) = open {
            self.stamp_window = Some(Window {
                id: Some(stamp.id),
                editing: false,
                form: StampForm::edit(&stamp),
            });
            self.form_error = None;
        }
    }

    // ── windows ─────────────────────────────────────────────────────────────

    fn open_new_stamp(&mut self, activity: GrainId) {
        let mut form = StampForm::new(Some(activity), jiff::Timestamp::now());
        // A stamp added while a past day is picked is most likely for that day.
        if let Some(Pick {
            activity: id,
            day: Some(day),
        }) = self.picked
            && id == activity
            && day != today()
        {
            form.when = format!("{day} 12:00");
        }
        self.stamp_window = Some(Window {
            id: None,
            editing: true,
            form,
        });
        self.form_error = None;
    }

    fn open_activity(&mut self, activity: &Activity) {
        self.activity_window = Some(Window {
            id: Some(activity.id),
            editing: false,
            form: ActivityForm::edit(activity),
        });
        self.form_error = None;
    }

    fn stamp_window(&mut self, ctx: &egui::Context) {
        let Some(window) = &mut self.stamp_window else {
            return;
        };
        let activities: Vec<(GrainId, String)> = self
            .data
            .as_ref()
            .map(|d| {
                d.activities
                    .iter()
                    .map(|a| (a.id, a.title.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let title_of = |id: Option<GrainId>| {
            activities
                .iter()
                .find(|(a, _)| Some(*a) == id)
                .map_or("(choose)".to_owned(), |(_, t)| t.clone())
        };
        let title = match window.id {
            None => "New stamp".to_owned(),
            Some(id) => format!("Stamp {id}"),
        };
        let mut open = true;
        let mut action = Action::None;
        egui::Window::new(title)
            .id(egui::Id::unique("tally_stamp_window"))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(420.0)
            .show(ctx, |ui| {
                let form = &mut window.form;
                egui::Grid::new("stamp_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Activity");
                        if window.editing {
                            egui::ComboBox::from_id_salt("stamp_activity")
                                .selected_text(title_of(form.activity))
                                .show_ui(ui, |ui| {
                                    for (id, title) in &activities {
                                        ui.selectable_value(&mut form.activity, Some(*id), title);
                                    }
                                });
                        } else {
                            ui.label(title_of(form.activity));
                        }
                        ui.end_row();
                        ui.label("Time");
                        if window.editing {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.when)
                                    .hint_text("YYYY-MM-DD HH:MM"),
                            );
                        } else {
                            ui.label(&form.when);
                        }
                        ui.end_row();
                    });
                ui.label("Comment");
                if window.editing {
                    ui.add(
                        egui::TextEdit::multiline(&mut form.comment)
                            .desired_rows(6)
                            .desired_width(f32::INFINITY)
                            .hint_text("Markdown"),
                    );
                } else if form.comment.trim().is_empty() {
                    ui.weak("No comment.");
                } else {
                    ui.label(&form.comment);
                }
                action = window_buttons(
                    ui,
                    window.editing,
                    window.id.is_some(),
                    self.sending,
                    &self.form_error,
                );
            });
        match action {
            Action::None => {}
            Action::Edit => window.editing = true,
            Action::Submit => {}
            Action::CancelEdit => {
                window.editing = false;
                // Back to the record as stored.
                if let Some(stamp) = window
                    .id
                    .and_then(|id| self.data.as_ref()?.stamps.iter().find(|s| s.id == id))
                {
                    window.form = StampForm::edit(stamp);
                }
                self.form_error = None;
            }
            Action::Delete => {
                if let Some(id) = window.id {
                    self.confirm = Some(Confirm::Stamp(id));
                    self.form_error = None;
                }
            }
        }
        if !open {
            self.stamp_window = None;
            self.form_error = None;
        } else if action == Action::Submit {
            self.send_stamp();
        }
    }

    fn activity_window(&mut self, ctx: &egui::Context) {
        let Some(window) = &mut self.activity_window else {
            return;
        };
        let title = match window.id {
            None => "New activity".to_owned(),
            Some(_) => window.form.title.clone(),
        };
        let mut open = true;
        let mut action = Action::None;
        egui::Window::new(title)
            .id(egui::Id::unique("tally_activity_window"))
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(420.0)
            .show(ctx, |ui| {
                let form = &mut window.form;
                egui::Grid::new("activity_fields")
                    .num_columns(2)
                    .show(ui, |ui| {
                        if let Some(id) = window.id {
                            ui.label("Id");
                            ui.monospace(id.to_string());
                            ui.end_row();
                        }
                        ui.label("Title");
                        if window.editing {
                            ui.add(
                                egui::TextEdit::singleline(&mut form.title).desired_width(280.0),
                            );
                        } else {
                            ui.label(&form.title);
                        }
                        ui.end_row();
                        ui.label("Unit");
                        if window.editing {
                            // Day is the default: an update sends it back as
                            // an empty unit, which removes the stored one.
                            let label = unit_label(form);
                            egui::ComboBox::from_id_salt("activity_unit")
                                .selected_text(label.clone())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut form.unit, Unit::default(), label);
                                    for unit in form::UNITS {
                                        ui.selectable_value(
                                            &mut form.unit,
                                            unit,
                                            form::unit_name(unit),
                                        );
                                    }
                                });
                        } else {
                            ui.label(unit_label(form));
                        }
                        ui.end_row();
                        ui.label("Target");
                        if window.editing {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut form.times)
                                        .desired_width(100.0)
                                        .hint_text("only counted"),
                                );
                                for bound in form::BOUNDS {
                                    ui.selectable_value(
                                        &mut form.bound,
                                        bound,
                                        form::bound_name(bound),
                                    );
                                }
                            });
                        } else {
                            ui.label(
                                form.target()
                                    .ok()
                                    .flatten()
                                    .map(|t| t.to_string())
                                    .unwrap_or_else(|| "only counted".to_owned()),
                            );
                        }
                        ui.end_row();
                        ui.label("Color");
                        let default = Tint::from_bytes(form.title.trim().as_bytes());
                        if window.editing {
                            let mut tint = form.color.map(color::to_tint);
                            // The value follows a drag, so copy it back every frame.
                            TintPicker::new(&mut tint, default)
                                .tone(Tone::Muted)
                                .show(ui);
                            form.color = tint.map(color::from_tint);
                        } else {
                            let tint = color::tint_of(form.color, form.title.trim());
                            let fill = theme::current(ui.ctx()).tint(Tone::Muted, tint);
                            let (chip, _) = ui.allocate_exact_size(
                                egui::vec2(CELL * 2.0, CELL),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(chip, 2.0, fill);
                        }
                        ui.end_row();
                    });
                ui.label("Description");
                if window.editing {
                    ui.add(
                        egui::TextEdit::multiline(&mut form.description)
                            .desired_rows(6)
                            .desired_width(f32::INFINITY)
                            .hint_text("Markdown"),
                    );
                } else if form.description.trim().is_empty() {
                    ui.weak("No description.");
                } else {
                    ui.label(&form.description);
                }
                action = window_buttons(
                    ui,
                    window.editing,
                    window.id.is_some(),
                    self.sending,
                    &self.form_error,
                );
            });
        match action {
            Action::None | Action::Submit => {}
            Action::Edit => window.editing = true,
            Action::CancelEdit => {
                window.editing = false;
                if let Some(activity) = window
                    .id
                    .and_then(|id| self.data.as_ref()?.activities.iter().find(|a| a.id == id))
                {
                    window.form = ActivityForm::edit(activity);
                }
                self.form_error = None;
            }
            Action::Delete => {
                if let Some(id) = window.id {
                    self.confirm = Some(Confirm::Activity {
                        id,
                        title: window.form.title.clone(),
                    });
                    self.form_error = None;
                }
            }
        }
        if !open {
            self.activity_window = None;
            self.form_error = None;
        } else if action == Action::Submit {
            self.send_activity();
        }
    }

    /// Ask before deleting. Nothing else can be clicked meanwhile.
    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.take() else {
            return;
        };
        let mut keep = true;
        let mut delete = false;
        egui::Modal::new(egui::Id::unique("tally_confirm_delete")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            match &confirm {
                Confirm::Stamp(_) => {
                    ui.heading("Delete this stamp?");
                }
                Confirm::Activity { title, .. } => {
                    ui.heading(format!("Delete {title}?"));
                    ui.label("All of its stamps are deleted with it, in every year.");
                }
            }
            ui.label("This cannot be undone.");
            if let Some(e) = &self.form_error {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let button = egui::Button::new(
                    egui::RichText::new("Delete").color(ui.visuals().error_fg_color),
                );
                if ui.add_enabled(!self.sending, button).clicked() {
                    delete = true;
                }
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
                if self.sending {
                    ui.spinner();
                }
            });
        });
        if delete {
            self.send_delete(&confirm);
        }
        if keep {
            self.confirm = Some(confirm);
        } else {
            self.form_error = None;
        }
    }
}

/// What the buttons under a record's window asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    Edit,
    Submit,
    CancelEdit,
    Delete,
}

/// The buttons under a record's window, and the form's error.
///
/// Showing a record offers Edit and Delete; a form offers Save (Add for a new
/// record) and, for an existing record, Cancel back to showing it.
fn window_buttons(
    ui: &mut egui::Ui,
    editing: bool,
    exists: bool,
    sending: bool,
    error: &Option<String>,
) -> Action {
    let mut action = Action::None;
    ui.separator();
    if let Some(e) = error {
        ui.colored_label(ui.visuals().error_fg_color, e);
    }
    ui.horizontal(|ui| {
        if !editing {
            if ui.button("Edit").clicked() {
                action = Action::Edit;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let delete = egui::Button::new(
                    egui::RichText::new("Delete").color(ui.visuals().error_fg_color),
                );
                if ui.add_enabled(!sending, delete).clicked() {
                    action = Action::Delete;
                }
            });
            return;
        }
        let label = if exists { "Save" } else { "Add" };
        if ui.add_enabled(!sending, egui::Button::new(label)).clicked() {
            action = Action::Submit;
        }
        if exists && ui.button("Cancel").clicked() {
            action = Action::CancelEdit;
        }
        if sending {
            ui.spinner();
        }
    });
    action
}

/// One activity's heatmap: a column per week, shaded by each day's count
/// against the activity's busiest day in view. Returns the day clicked.
fn heatmap_ui(
    ui: &mut egui::Ui,
    grid: Grid,
    counts: &BTreeMap<Date, u32>,
    picked: Option<Date>,
    tint: Tint,
) -> Option<Date> {
    let max = counts.values().copied().max().unwrap_or(0);
    let palette = color::shades(&theme::current(ui.ctx()), tint);
    let step = CELL + GAP;
    let size = egui::vec2(LABEL_W + heatmap::WEEKS as f32 * step, LABEL_H + 7.0 * step);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let painter = ui.painter_at(rect);
    let origin = rect.min + egui::vec2(LABEL_W, LABEL_H);
    let font = egui::FontId::proportional(10.0);
    let text_color = ui.visuals().weak_text_color();

    for (row, name) in [(0, "Mon"), (2, "Wed"), (4, "Fri")] {
        painter.text(
            egui::pos2(rect.min.x, origin.y + row as f32 * step + CELL / 2.0),
            egui::Align2::LEFT_CENTER,
            name,
            font.clone(),
            text_color,
        );
    }

    let hovered = response.hover_pos();
    let mut hovered_day = None;
    for week in 0..heatmap::WEEKS {
        let x = origin.x + week as f32 * step;
        // A month's label goes over the column its first day is in.
        if let Some(first) = (0..7)
            .filter_map(|d| grid.day(week, d))
            .find(|d| d.day() == 1)
        {
            painter.text(
                egui::pos2(x, rect.min.y),
                egui::Align2::LEFT_TOP,
                first.strftime("%b").to_string(),
                font.clone(),
                text_color,
            );
        }
        for weekday in 0..7 {
            let Some(day) = grid.day(week, weekday) else {
                continue;
            };
            let cell = egui::Rect::from_min_size(
                egui::pos2(x, origin.y + weekday as f32 * step),
                egui::vec2(CELL, CELL),
            );
            let count = counts.get(&day).copied().unwrap_or(0);
            let fill = palette[usize::from(heatmap::level(count, max))];
            painter.rect_filled(cell, 2.0, fill);
            let is_hovered = hovered.is_some_and(|p| cell.expand(GAP / 2.0).contains(p));
            if picked == Some(day) || is_hovered {
                painter.rect_stroke(
                    cell,
                    2.0,
                    egui::Stroke::new(1.5, ui.visuals().strong_text_color()),
                    egui::StrokeKind::Outside,
                );
            }
            if is_hovered {
                hovered_day = Some((day, count));
            }
        }
    }

    let clicked = response.clicked();
    if let Some((day, count)) = hovered_day {
        let noun = if count == 1 { "stamp" } else { "stamps" };
        response.on_hover_text_at_pointer(format!("{count} {noun} on {day}"));
    }
    clicked.then_some(hovered_day.map(|(day, _)| day)).flatten()
}

/// "Less ■■■■■ More", in grey: every heatmap shares it, each in its own
/// colour.
fn legend(ui: &mut egui::Ui) {
    // Laid out right to left: the last swatch first.
    ui.weak("More");
    let neutral = Tint::Swatch(theme::Swatch::Neutral);
    for fill in color::shades(&theme::current(ui.ctx()), neutral)
        .into_iter()
        .rev()
    {
        let (cell, _) = ui.allocate_exact_size(egui::vec2(CELL, CELL), egui::Sense::hover());
        ui.painter().rect_filled(cell, 2.0, fill);
    }
    ui.weak("Less");
}

/// "a stamp for <activity> at <time>" from the stamp JSON the server
/// answered with.
fn describe_stamp(text: &str, data: Option<&Data>) -> String {
    let Ok(stamp) = serde_json::from_str::<Stamp>(text) else {
        return "the stamp".to_owned();
    };
    let title = data
        .and_then(|d| d.activities.iter().find(|a| a.id == stamp.activity))
        .map_or_else(|| stamp.activity.to_string(), |a| a.title.clone());
    format!("a stamp for {title} at {}", form::shown(stamp.timestamp))
}

fn describe_activity(text: &str) -> String {
    match serde_json::from_str::<Activity>(text) {
        Ok(activity) => format!("Saved {}.", activity.title),
        Err(_) => "Saved the activity.".to_owned(),
    }
}

fn describe_deleted_activity(text: &str) -> String {
    match serde_json::from_str::<ActivityDeleted>(text) {
        Ok(deleted) => {
            let noun = if deleted.stamps_deleted == 1 {
                "stamp"
            } else {
                "stamps"
            };
            format!(
                "Deleted {} and its {} {noun}.",
                deleted.activity.title, deleted.stamps_deleted
            )
        }
        Err(_) => "Deleted the activity.".to_owned(),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// The unit as a window's label: the default says so, since an update sends
/// it back as an empty unit, which removes the stored one.
fn unit_label(form: &form::ActivityForm) -> String {
    if form.unit == Unit::default() {
        format!("{} (default)", form::unit_name(form.unit))
    } else {
        form::unit_name(form.unit).to_owned()
    }
}

fn today() -> Date {
    sapphire_tally_core::time::local_date(jiff::Timestamp::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(id: &str, activity: &str, ts: &str) -> Stamp {
        Stamp {
            id: id.parse().unwrap(),
            activity: activity.parse().unwrap(),
            timestamp: sapphire_tally_core::time::parse(ts).unwrap(),
            comment: None,
        }
    }

    #[test]
    fn a_day_clicked_again_goes_back_to_the_whole_activity() {
        let a: GrainId = "012atvw".parse().unwrap();
        let b: GrainId = "012atvx".parse().unwrap();
        let day = jiff::civil::date(2026, 9, 5);
        let picked = Pick::day_clicked(None, a, day);
        assert_eq!(
            picked,
            Pick {
                activity: a,
                day: Some(day)
            }
        );
        assert_eq!(
            Pick::day_clicked(Some(picked), a, day),
            Pick {
                activity: a,
                day: None
            }
        );
        assert_eq!(
            Pick::day_clicked(Some(picked), b, day),
            Pick {
                activity: b,
                day: Some(day)
            },
            "the same day in another activity is picked, not dropped"
        );
    }

    #[test]
    fn a_pick_lists_its_stamps_newest_first() {
        let stamps = [
            stamp("012ats1", "012atvw", "2026-09-05T08:00:00"),
            stamp("012ats2", "012atvw", "2026-09-06T00:10:00"),
            stamp("012ats3", "012atvx", "2026-09-05T12:00:00"),
            stamp("012ats4", "012atvw", "2026-09-05T23:30:00"),
        ];
        let ids = |pick: Pick| -> Vec<String> {
            pick.stamps(&stamps)
                .iter()
                .map(|s| s.id.to_string())
                .collect()
        };
        let activity = "012atvw".parse().unwrap();
        assert_eq!(
            ids(Pick {
                activity,
                day: None
            }),
            ["012ats2", "012ats4", "012ats1"]
        );
        let day = Some(jiff::civil::date(2026, 9, 5));
        assert_eq!(ids(Pick { activity, day }), ["012ats4", "012ats1"]);
    }

    #[test]
    fn a_stamp_is_described_by_its_activity() {
        let activity = Activity {
            id: "012atvw".parse().unwrap(),
            title: "筋トレ".into(),
            unit: None,
            target: None,
            color: None,
            description: None,
        };
        let data = Data {
            activities: vec![activity],
            stamps: vec![],
        };
        let text =
            r#"{"id":"012atvx","activity":"012atvw","timestamp":"2026-09-05T09:12:00+09:00"}"#;
        // Shown in the host's time zone, whatever offset the server wrote.
        let shown = "2026-09-05T09:12:00+09:00"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H:%M")
            .to_string();
        assert_eq!(
            describe_stamp(text, Some(&data)),
            format!("a stamp for 筋トレ at {shown}")
        );
        assert_eq!(describe_stamp("not json", None), "the stamp");
    }

    #[test]
    fn a_deleted_activity_says_how_many_stamps_went() {
        let text = r#"{"activity":{"id":"012atvw","title":"筋トレ"},"stamps_deleted":3}"#;
        assert_eq!(
            describe_deleted_activity(text),
            "Deleted 筋トレ and its 3 stamps."
        );
    }
}
