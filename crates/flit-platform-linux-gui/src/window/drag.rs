use super::arrival::Arrival;
use super::*;

fn file_drag_data(paths: &[FsPath]) -> Box<dyn DataTransferSend> {
    DataTransferSendBuilder::new(crate::shell::uri_list(paths))
        .with_type(TypeHint::UriList, |list: &String, _| {
            tracing::info!("drag target requested the URI list");
            Some(list.clone())
        })
        .build()
}

pub(super) fn drag_out(el: &dyn ActiveEventLoop, source: winit::window::WindowId, paths: Vec<FsPath>, scale: f32) -> Option<DataTransferId> {
    if let Ok(RawDisplayHandle::Xlib(x)) = el.display_handle().map(|h| h.as_raw()) {
        crate::xdnd::release_pointer_of(x.display.map_or(std::ptr::null_mut(), |d| d.as_ptr()));
        background("flit-drag", move || match crate::xdnd::drag(paths, scale) {
            Ok(outcome) => tracing::info!("drag out of Flit: {outcome:?}"),
            Err(e) => tracing::info!("cannot drag files out of Flit here: {e}"),
        });
        return None;
    }
    let path_count = paths.len();
    let data = file_drag_data(&paths);
    let picture = crate::xdnd::drag_picture_soon(paths, scale);
    let hot = (picture.width / 4) as i32;
    let rgba = flit_core::preview::straight_rgba(&picture.rgba);
    let icon = winit::icon::RgbaIcon::new(rgba, picture.width, picture.height).ok().map(|icon| winit::event_loop::DragIcon { icon: icon.into(), offset_x: hot, offset_y: hot });
    let wayland = el.is_wayland();
    tracing::info!(wayland, path_count, icon = icon.is_some(), width = picture.width, height = picture.height, "requesting outgoing file drag");
    match el.start_drag(source, data, &[DndAction::Copy, DndAction::Move], icon) {
        Ok(id) => {
            tracing::info!(wayland, ?id, "outgoing file drag request submitted");
            Some(id)
        }
        Err(error) => {
            tracing::info!(wayland, %error, "outgoing file drag request failed");
            None
        }
    }
}

fn dragged_kinds(el: &dyn ActiveEventLoop, id: DataTransferId, direct_save: bool) -> Vec<TypeHint> {
    let offered: Vec<TypeHint> = el.data_transfer(id).map(|t| t.available_types().into_iter().filter_map(|ty| ty.hint()).collect()).unwrap_or_default();
    crate::dropped::fetched(&offered, direct_save)
}

fn direct_save_offer(el: &dyn ActiveEventLoop, id: DataTransferId) -> Option<(crate::xds::Offer, winit::platform::x11::SelectionType)> {
    use winit::platform::x11::SelectionType;
    if el.is_wayland() {
        return None;
    }
    let transfer = el.data_transfer(id).ok()?;
    let unknown: Vec<SelectionType> = transfer.available_types().into_iter().filter(|ty| ty.hint().is_none()).filter_map(|ty| ty.cast_ref::<SelectionType>().cloned()).collect();
    if unknown.is_empty() {
        return None;
    }
    let atoms: Vec<u32> = unknown.iter().map(SelectionType::atom).collect();
    let offer = crate::xds::probe(crate::xds::x11()?, &atoms)?;
    let kind = unknown.into_iter().find(|ty| ty.atom() == offer.atom)?;
    Some((offer, kind))
}

#[derive(Clone, Copy)]
struct Release {
    action: Option<DndAction>,
}

enum Payload {
    Fetching { kinds: std::vec::IntoIter<TypeHint>, released: Option<Release> },
    Files(Vec<FsPath>),
    Content(Option<crate::dropped::Content>),
}

impl Payload {
    fn defer_drop(&mut self, action: Option<DndAction>) -> bool {
        let Self::Fetching { released, .. } = self else { return false };
        *released = Some(Release { action });
        true
    }

    fn fallback(&self, xds: bool) -> Option<Self> {
        (xds && matches!(self, Self::Fetching { released: None, kinds } if kinds.len() == 0)).then_some(Self::Content(None))
    }
}

pub(super) struct Incoming {
    id: DataTransferId,
    at: (f32, f32),
    payload: Payload,
    proposed: Option<DndAction>,
    preferred: Option<DndAction>,
    ask: bool,
    xds: Option<(crate::xds::Offer, winit::platform::x11::SelectionType)>,
}

const OFFERED_TO_FLIT: u32 = drop_effect::COPY | drop_effect::MOVE | drop_effect::LINK;

impl<H: WindowHandler<LinuxWindows>> Loop<H> {
    fn drop_keys(&self, el: &dyn ActiveEventLoop) -> Option<Mods> {
        if !el.is_wayland() {
            return Some(crate::xdnd::pointer_mods().unwrap_or_else(|| input::mods(self.mods)));
        }
        self.outgoing.is_some().then(|| input::mods(self.mods))
    }

    fn arrive(&mut self, el: &dyn ActiveEventLoop, i: usize, arrival: Arrival, proposed: Option<DndAction>) {
        let keys = self.drop_keys(el);
        let (handler, w) = (&mut self.handler, &self.nodes[i].window);
        let Some(d) = self.incoming.as_mut() else { return };
        let (paths, external) = match &d.payload {
            Payload::Fetching { .. } => return,
            Payload::Files(paths) => (paths.as_slice(), false),
            Payload::Content(_) => (&[][..], true),
        };
        let (mods, ask) = crate::xdnd::incoming_choice(external, keys, proposed, d.preferred);
        let (x, y) = (d.at.0, d.at.1);
        let allowed = if external { drop_effect::COPY } else { OFFERED_TO_FLIT };
        let enter = arrival.enter(paths, d.at, mods, allowed, ask, d.ask);
        d.ask = ask;
        let dropping = matches!(arrival, Arrival::Drop | Arrival::LateDrop);
        let mut saving = None;
        let event = match enter {
            Some(enter) if matches!(arrival, Arrival::Enter) => enter,
            enter => {
                if let Some(enter) = enter {
                    handler.drag(w, DragEvent::Leave);
                    handler.drag(w, enter);
                }
                if dropping {
                    let content = match &mut d.payload {
                        Payload::Content(value) => value.take(),
                        _ => None,
                    };
                    if let Some(url) = content.as_ref().and_then(crate::dropped::Content::repository_url) {
                        if handler.drag(w, DragEvent::DropRepository { x, y, url: url.to_owned() }).effect != drop_effect::NONE {
                            self.incoming = None;
                            return;
                        }
                    }
                    let fallback = content.and_then(|content| content.file(S::UiDroppedText.t(), S::UiDroppedImage.t()));
                    let offer = d.xds.take().filter(|_| matches!(arrival, Arrival::Drop));
                    saving = offer.and_then(|(offer, kind)| match crate::xds::prepare(&offer, fallback.clone(), &std::env::temp_dir()) {
                        Ok(pending) => Some((pending, kind)),
                        Err(e) => {
                            tracing::info!("cannot prepare a folder for a file saved by the drag source: {e}");
                            None
                        }
                    });
                    match (&saving, fallback) {
                        (Some((pending, _)), _) => DragEvent::DropData { x, y, data: pending.data.clone() },
                        (None, Some(file)) => DragEvent::DropData { x, y, data: Arc::new(file) },
                        (None, None) if external => DragEvent::Leave,
                        (None, None) => DragEvent::Drop { x, y, mods, allowed },
                    }
                } else {
                    DragEvent::Over { x, y, mods, allowed }
                }
            }
        };
        let reply = handler.drag(w, event);
        let effect = reply.effect;
        if crate::xdnd::chose_freely(keys, proposed, d.preferred) {
            d.preferred = crate::xdnd::wire_action(effect);
        }
        let id = d.id;
        if dropping {
            self.incoming = None;
        } else {
            let _ = el.set_valid_dnd_actions(id, &crate::xdnd::incoming_actions(external, effect, d.preferred));
        }
        if let Some((pending, kind)) = saving {
            self.direct_save(el, id, pending, &kind);
        }
    }

    fn abandon_save(&mut self) {
        if let Some((_, sender)) = self.xds_wait.take() {
            let _ = sender.send(crate::xds::Reply::Abandoned);
        }
    }

    fn direct_save(&mut self, el: &dyn ActiveEventLoop, id: DataTransferId, pending: crate::xds::Pending, kind: &winit::platform::x11::SelectionType) {
        use crate::xds::Link;
        if Arc::strong_count(&pending.data) < 2 {
            return crate::xds::forget(&pending.data);
        }
        let asked = crate::xds::x11().is_some_and(|link| link.write_uri(pending.window, &pending.uri)) && el.fetch_data_transfer(id, kind).map_err(|e| tracing::info!("cannot ask the drag source to save the file: {e}")).is_ok();
        if asked {
            self.abandon_save();
            self.xds_wait = Some((id, pending.sender));
        } else {
            let _ = pending.sender.send(crate::xds::Reply::Declined);
        }
    }

    fn fetch_next(&mut self, el: &dyn ActiveEventLoop, i: usize, id: DataTransferId) {
        let Some(d) = self.incoming.as_mut().filter(|d| d.id == id) else { return };
        let Payload::Fetching { kinds, .. } = &mut d.payload else { return };
        while let Some(kind) = kinds.as_slice().first() {
            match el.fetch_data_transfer(id, kind) {
                Ok(_) => return,
                Err(e) => tracing::debug!("cannot read {kind:?} from the dragged data: {e}"),
            }
            kinds.next();
        }
        if let Some(payload) = d.payload.fallback(d.xds.is_some()) {
            self.begin_drag(el, i, payload);
        } else {
            self.incoming = None;
            let _ = el.set_valid_dnd_actions(id, &[]);
        }
    }

    fn begin_drag(&mut self, el: &dyn ActiveEventLoop, i: usize, payload: Payload) {
        let Some(d) = self.incoming.as_mut() else { return };
        let Payload::Fetching { released, .. } = d.payload else { return };
        let proposed = d.proposed;
        d.payload = payload;
        self.arrive(el, i, Arrival::Enter, proposed);
        if let Some(release) = released {
            self.arrive(el, i, Arrival::LateDrop, release.action);
        }
    }

    pub(super) fn drag_in(&mut self, el: &dyn ActiveEventLoop, i: usize, event: WindowEvent) -> Option<WindowEvent> {
        match event {
            WindowEvent::DragEntered { id, position } => {
                let at = position.map_or((0.0, 0.0), |p| (p.x as f32, p.y as f32));
                let offered = crate::xdnd::offered_actions(drop_effect::COPY, None);
                self.abandon_save();
                let xds = direct_save_offer(el, id);
                let payload = Payload::Fetching { kinds: dragged_kinds(el, id, xds.is_some()).into_iter(), released: None };
                self.incoming = Some(Incoming { id, at, payload, proposed: None, preferred: offered.first().copied(), ask: false, xds });
                let _ = el.set_valid_dnd_actions(id, &offered);
                self.fetch_next(el, i, id);
            }
            WindowEvent::DataTransferReceived { id, value, .. } if self.xds_wait.as_ref().is_some_and(|(waiting, _)| *waiting == id) => {
                let answer = crate::xds::reply(&value.try_as_bytes().unwrap_or_default());
                if let Some((_, sender)) = self.xds_wait.take() {
                    let _ = sender.send(answer);
                }
            }
            WindowEvent::DataTransferReceived { id, value, .. } if self.incoming.as_ref().is_some_and(|d| d.id == id && matches!(d.payload, Payload::Fetching { .. })) => {
                let bytes = value.try_as_bytes().unwrap_or_default();
                let d = self.incoming.as_mut()?;
                let Payload::Fetching { kinds, .. } = &mut d.payload else { return None };
                let payload = match crate::dropped::interpret(kinds.next(), &bytes) {
                    Some(crate::dropped::Dragged::Files(paths)) => {
                        d.xds = None;
                        Payload::Files(paths)
                    }
                    Some(crate::dropped::Dragged::Content(content)) => Payload::Content(Some(content)),
                    None => {
                        self.fetch_next(el, i, id);
                        return None;
                    }
                };
                self.begin_drag(el, i, payload);
            }
            WindowEvent::DragPosition { id, position, proposed_action } => {
                let d = self.incoming.as_mut().filter(|d| d.id == id)?;
                d.at = (position.x as f32, position.y as f32);
                d.proposed = proposed_action;
                if !matches!(d.payload, Payload::Fetching { .. }) {
                    self.arrive(el, i, Arrival::Over, proposed_action);
                }
            }
            WindowEvent::DragDropped { id, proposed_action } => {
                let d = self.incoming.as_mut().filter(|d| d.id == id)?;
                if proposed_action == Some(DndAction::Ask) {
                    let _ = el.set_valid_dnd_actions(id, &[DndAction::Copy]);
                }
                if d.payload.defer_drop(proposed_action) {
                    return None;
                }
                self.arrive(el, i, Arrival::Drop, proposed_action);
            }
            WindowEvent::DragLeft { id } => {
                if self.incoming.take_if(|d| d.id == id).is_some_and(|d| !matches!(d.payload, Payload::Fetching { .. })) {
                    self.handler.drag(&self.nodes[i].window, DragEvent::Leave);
                }
            }
            WindowEvent::OutgoingDragDropped { id, action } => {
                tracing::info!(?id, ?action, "drag out of Flit dropped");
                self.outgoing.take_if(|o| *o == id);
            }
            WindowEvent::OutgoingDragCanceled { id } => {
                tracing::info!(?id, "drag out of Flit canceled");
                self.outgoing.take_if(|o| *o == id);
            }
            other => return Some(other),
        }
        None
    }
}

#[cfg(test)]
#[path = "../../test/drag_arrival.rs"]
mod tests;
