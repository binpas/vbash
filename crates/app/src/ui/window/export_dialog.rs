// SPDX-License-Identifier: GPL-3.0-only

use std::{cell::Cell, mem, path::Path, rc::Rc};

use gpui_kit::{div, prelude::*, px, AnyElement, App, Context, Entity, SharedString, TestSupportExt as _, Window};
use gpui_kit::component::{
    button::ButtonVariants,
    searchable_list::SearchableListItem,
    select::{Select, SelectState},
    ActiveTheme, Disableable, IndexPath, Sizable, WindowExt,
};
use vbash_core::{def::Native, patch::ModuleId, timeline::{Timeline, TIMELINE_KEY}};
use vbash_engine::Format;

use super::{button, dim, sender, Owner, VbashWindow, RATES, RESOLUTIONS};
use crate::session::{ensure_mp4, Command, ExportState};

#[derive(Clone)]
struct OptionItem<T> {
    value: T,
    label: SharedString,
}

impl<T: Copy + PartialEq> SearchableListItem for OptionItem<T> {
    type Value = T;
    fn title(&self) -> SharedString { self.label.clone() }
    fn value(&self) -> &T { &self.value }
}

type Picker<T> = Entity<SelectState<Vec<OptionItem<T>>>>;

fn picker<T: Copy + PartialEq + 'static>(
    items: impl IntoIterator<Item = (T, SharedString)>, default: T, window: &mut Window, cx: &mut App,
) -> Picker<T> {
    let items: Vec<_> = items.into_iter().map(|(value, label)| OptionItem { value, label }).collect();
    let initial = items.iter().position(|item| item.value == default).unwrap_or(0);
    cx.new(|cx| SelectState::new(items, Some(IndexPath::new(initial)), window, cx).searchable(false))
}

fn row<T: Copy + PartialEq + 'static>(id: &'static str, label: &'static str, state: &Picker<T>) -> impl IntoElement {
    div().flex().items_center().gap_3()
        .child(div().w(px(105.)).flex_none().text_sm().child(label))
        .child(div().flex_1().min_w_0().child(
            Select::new(state).id(id).accessibility_label(label).small().menu_max_h(px(220.))))
}

impl VbashWindow {
    pub(super) fn export_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing { return; }
        if let Some(message) = self.session.export_blocker() {
            self.session.status = message.into();
            cx.notify();
            return;
        }

        let mut first_nonempty = None;
        let timelines: Vec<_> = self.session.patch.modules.iter().filter(|m| m.def.native() == Some(Native::Timeline))
            .map(|m| {
                let timeline = Timeline::parse(m.setting(TIMELINE_KEY));
                let suffix = if let Some(clip) = timeline.clips().next() {
                    first_nonempty.get_or_insert(m.id);
                    Path::new(&clip.path).file_name().and_then(|name| name.to_str()).unwrap_or(&clip.path)
                } else {
                    "empty"
                };
                (m.id, format!("Timeline #{} · {suffix}", m.id.0).into())
            }).collect();
        let Some(first_nonempty) = first_nonempty else {
            self.session.status = if timelines.is_empty() { "Add a Timeline module before exporting" }
                else { "Add at least one clip to a Timeline before exporting" }.into();
            cx.notify();
            return;
        };
        let initial = self.selected().filter(|id| timelines.iter().any(|(module, _)| module == id)).unwrap_or(first_nonempty);
        let format = self.session.format;
        let timeline = picker(timelines, initial, window, cx);
        let range = picker([(false, "Entire Timeline".into()), (true, "Loop".into())], false, window, cx);
        let resolution = picker(RESOLUTIONS.map(|(w, h)| ((w, h), format!("{w}×{h}").into())),
            (format.width, format.height), window, cx);
        let rate = picker(RATES.map(|fps| (fps, format!("{fps} fps").into())), format.fps, window, cx);
        let view = cx.weak_entity();
        let epoch = self.patch_epoch;
        let error = Rc::new(Cell::new(None::<&'static str>));
        window.activate_window();
        window.open_dialog(cx, move |dialog, _, cx| {
            let fields = div().flex().flex_col().gap_2()
                .child(row("export-timeline", "Timeline", &timeline))
                .child(row("export-range", "Range", &range))
                .child(row("export-resolution", "Resolution", &resolution))
                .child(row("export-fps", "Frame rate", &rate));
            let problem = error.get();
            let (view, error) = (view.clone(), error.clone());
            let (timeline, range, resolution, rate) = (timeline.clone(), range.clone(), resolution.clone(), rate.clone());
            let choose = button("export-choose-file", "Choose File…").primary().on_click(move |_, window, cx| {
                // Each picker starts with a selection and does not allow clearing it.
                let timeline = *timeline.read(cx).selected_value().expect("an export timeline is selected");
                let loop_only = *range.read(cx).selected_value().expect("an export range is selected");
                let (width, height) = *resolution.read(cx).selected_value().expect("an export resolution is selected");
                let fps = *rate.read(cx).selected_value().expect("an export frame rate is selected");
                let _ = view.update(cx, |this, cx| {
                    if this.patch_epoch != epoch {
                        error.set(Some("The patch changed. Close this dialog and open Export again."));
                    } else if let Err(message) = this.session.check_export(timeline) {
                        error.set(Some(message));
                    } else {
                        window.close_dialog(cx);
                        this.export_save_dialog(timeline, loop_only, Format { width, height, fps }, window, cx);
                        return;
                    }
                    window.refresh();
                });
            });
            let cancel = button("export-settings-cancel", "Cancel").ghost().on_click(|_, window, cx| window.close_dialog(cx));
            dialog.title("Export MP4").width(px(460.)).child(div().id("export-settings").test_support().flex().flex_col().gap_3()
                .child(fields)
                .child(dim("The patch is captured when export starts. Live inputs use their current values during rendering. Audio comes from the main Output’s patched sound input. Projection warp is not applied.", cx))
                .children(problem.map(|message| div().id("export-settings-error").test_support().text_sm()
                    .text_color(cx.theme().danger).child(message)))
                .child(div().flex().justify_end().gap_2().child(cancel).child(choose)))
        });
    }

    fn export_save_dialog(&mut self, timeline: ModuleId, loop_only: bool, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        if mem::replace(&mut self.choosing, true) { return; }
        let session = &self.session;
        let mut name = session.path.as_deref().and_then(Path::file_name).map(Path::new)
            .or_else(|| session.example.as_deref().map(Path::new)).unwrap_or_else(|| Path::new("Untitled")).to_path_buf();
        name.set_extension("mp4");
        let mut dialog = rfd::AsyncFileDialog::new().set_parent(window).set_title("Export MP4").add_filter("MP4 video", &["mp4"])
            .set_file_name(name.to_string_lossy());
        if let Some(dir) = &session.patch_dir { dialog = dialog.set_directory(dir); }
        let replace = rfd::AsyncMessageDialog::new().set_parent(window).set_title("Replace the existing MP4?")
            .set_level(rfd::MessageLevel::Warning).set_buttons(rfd::MessageButtons::YesNo);
        let epoch = self.patch_epoch;
        cx.spawn_in(window, async move |this, cx| {
            let mut path = dialog.save_file().await.map(|file| file.path().to_path_buf());
            // If adding the extension changes the destination, the save picker did not confirm that file.
            if let Some(file) = &mut path
                && ensure_mp4(file) && file.exists()
                && replace.set_description(format!("{} already exists.", file.display())).show().await != rfd::MessageDialogResult::Yes
            {
                path = None;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing = false;
                if let Some(path) = path {
                    if this.patch_epoch != epoch {
                        this.session.status = "The patch changed while choosing an export file; open Export again".into();
                        cx.notify();
                    } else {
                        this.send(Command::Export { path, timeline, loop_only, format }, window, cx);
                    }
                }
            });
        }).detach();
    }

    pub(super) fn export_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.session.export?;
        let text: SharedString = match state {
            ExportState::Starting => "Preparing export…".into(),
            ExportState::Rendering { completed, total } => format!("Export: {completed} / {total} frames").into(),
            ExportState::Cancelling => "Cancelling export…".into(),
        };
        Some(div().id("export-progress").test_support().flex().items_center().gap_2().flex_none().child(text)
            .child(button("export-cancel", "Cancel Export").xsmall().disabled(state == ExportState::Cancelling)
                .on_click(sender(cx, || Command::CancelExport))).into_any_element())
    }
}
