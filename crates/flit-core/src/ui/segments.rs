use super::App;
use super::archive::Kind;
use super::form::{Control, Form};
use super::menu::Menu;
use super::ops::Then;
use crate::i18n::S;
use crate::location::ProviderId;
use crate::path::FsPath;
use crate::provider::FileOp;
use crate::segments::set_stem;
use crate::undo::Origin;

fn split_plan(form: &Form, bytes: u64) -> Option<(u64, u64)> {
    let unit = [1u64 << 10, 1 << 20, 1 << 30].get(form.choice(2)).copied()?;
    let size = form.text(1).trim().parse::<u64>().ok()?.checked_mul(unit)?;
    let count = bytes.checked_div(size).map(|_| bytes.div_ceil(size).max(1))?;
    (count <= 999).then_some((size, count))
}

fn update_plan(form: &mut Form) {
    let Kind::Segments { source, split: true, bytes } = &form.kind else { return };
    let Some((_, count)) = split_plan(form, *bytes) else { return form.say(S::SegmentsInvalidSize.t(), true) };
    let original = crate::name::display(source.file_name());
    let stem = std::path::Path::new(original.as_ref()).file_stem().and_then(|s| s.to_str()).unwrap_or(&original);
    let range = if count == 1 { format!("{stem}.001") } else { format!("{stem}.001 … {stem}.{count:03}") };
    form.say(format!("{} · {range} + {stem}.crc", crate::trn!(crate::i18n::P::SegmentsParts, count)), false);
}

impl App {
    pub(super) fn segments_changed(&mut self) {
        if let Some(form) = self.dialogs.form.as_mut() {
            update_plan(form);
        }
    }

    fn segment_source(&self) -> Option<FsPath> {
        let tab = self.tab();
        if tab.view_loc.provider() != ProviderId::Local || tab.view_loc.is_recycle_bin() || self.archive_view().is_some() {
            return None;
        }
        let view = tab.view.as_ref()?;
        let [index]: [u32; 1] = self.selected_items().try_into().ok()?;
        let entry = &view.listing().entries[index as usize];
        if entry.is_dir() {
            return None;
        }
        tab.entry_location(index)?.to_windows()
    }

    pub(super) fn segments_menu(&self, menu: &mut Menu) {
        let Some(item) = self.segment_source() else { return };
        menu.action("file.split", S::SegmentsSplit.t());
        if std::str::from_utf8(item.file_name()).ok().and_then(set_stem).is_some() {
            menu.action("file.join", S::SegmentsJoin.t());
        }
    }

    pub(super) fn segments_dialog(&mut self, split: bool) {
        let Some(source) = self.segment_source() else { return self.status(S::SegmentsInvalidSource.t()) };
        if !split && std::str::from_utf8(source.file_name()).ok().and_then(set_stem).is_none() {
            return self.status(S::SegmentsInvalidSet.t());
        }
        let Some(parent) = source.parent() else { return };
        let cmd = if split { S::SegmentsSplit } else { S::SegmentsJoin };
        let mut controls = vec![Control::text(if split { S::SegmentsDestination.t() } else { S::ArchiveExtractTo.t() }, &parent.display(), S::ArchiveExtractToHint.t())];
        let mut bytes = 0;
        if split {
            let Some(index) = self.selected_items().first().copied() else { return };
            let Some(view) = &self.tab().view else { return };
            bytes = view.listing().entries[index as usize].size;
            let mut size = Control::text(S::SegmentsSize.t(), "100", S::SegmentsSize.t());
            if let Control::Text { field, .. } = &mut size {
                field.edit.select_all();
            }
            controls.push(size);
            controls.push(Control::choice(S::SegmentsUnit.t(), vec![S::SegmentsKib.t().into(), S::SegmentsMib.t().into(), S::SegmentsGib.t().into()], 1));
        }
        let mut form = Form::new(Kind::Segments { source, split, bytes }, cmd.t(), controls, vec![cmd.t(), S::WidgetsCancel.t()]);
        if split {
            form.focus = 1;
            update_plan(&mut form);
        }
        self.open_form(form);
    }

    pub(super) fn submit_segments(&mut self, mut f: Form) -> Option<Form> {
        let Kind::Segments { source, split, bytes } = &f.kind else { return None };
        let Some(dest) = self.caps.native_path(f.text(0).trim()) else {
            f.say(S::SettingsPageStatusBadFolder.t(), true);
            return Some(f);
        };
        let part_size = if *split {
            let Some((size, _)) = split_plan(&f, *bytes) else {
                f.say(S::SegmentsInvalidSize.t(), true);
                return Some(f);
            };
            Some(size)
        } else {
            None
        };
        self.start_op(FileOp::Segments { source: source.clone(), dest, part_size }, Origin::Fresh, Then::Select);
        None
    }
}
