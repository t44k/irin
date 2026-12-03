use smithay::backend::renderer::utils::{on_commit_buffer_handler, with_renderer_surface_state};
use smithay::desktop::{PopupKind, WindowSurfaceType, find_popup_root_surface, layer_map_for_output};
use smithay::input::pointer::{CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::calloop::Interest;
use smithay::reexports::wayland_server::{Client, Resource};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes,
    add_blocker, add_pre_commit_hook, get_parent, is_sync_subsurface, with_states,
};
use smithay::wayland::dmabuf::get_dmabuf;
use smithay::wayland::seat::WaylandFocus;
use smithay::wayland::shell::wlr_layer::LayerSurfaceData;

use crate::state::{ClientState, State};
use crate::wm::Unmapped;

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.oppas.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<ClientState>().expect("oppas client data").compositor_state
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        // Don't latch a dmabuf before the GPU finished writing it: the commit waits for its
        // explicit-sync acquire point if it came with one, else for the buffer's fence, instead
        // of stalling the compositor at render time.
        add_pre_commit_hook::<Self, _>(surface, |state, _dh, surface| {
            let (dmabuf, acquire) = with_states(surface, |states| {
                let acquire = states
                    .cached_state
                    .get::<smithay::wayland::drm_syncobj::DrmSyncobjCachedState>()
                    .pending()
                    .acquire_point
                    .clone();
                let mut attrs = states.cached_state.get::<SurfaceAttributes>();
                let dmabuf = match attrs.pending().buffer.as_ref() {
                    Some(BufferAssignment::NewBuffer(buffer)) => get_dmabuf(buffer).cloned().ok(),
                    _ => None,
                };
                (dmabuf, acquire)
            });
            let Some(dmabuf) = dmabuf else { return };
            let Some(client) = surface.client() else { return };
            if let Some(Ok((blocker, source))) = acquire.map(|point| point.generate_blocker()) {
                let client = client.clone();
                let res = state.oppas.loop_handle.insert_source(source, move |_, _, state| {
                    let dh = state.oppas.display_handle.clone();
                    state.client_compositor_state(&client).blocker_cleared(state, &dh);
                    Ok(())
                });
                if res.is_ok() {
                    add_blocker(surface, blocker);
                    return;
                }
            }
            let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) else { return };
            let res = state.oppas.loop_handle.insert_source(source, move |_, _, state| {
                let dh = state.oppas.display_handle.clone();
                state.client_compositor_state(&client).blocker_cleared(state, &dh);
                Ok(())
            });
            if res.is_ok() {
                add_blocker(surface, blocker);
            }
        });
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        self.oppas.note_pacing_commit(surface);
        self.backend.early_import(surface);

        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            self.toplevel_commit(&root);
            if let Some(output) = self
                .oppas
                .output_for_root(&root)
                .or_else(|| self.oppas.playing_window_output(&root))
                .or_else(|| self.oppas.captured_window_output(&root))
                .or_else(|| self.oppas.window_for_surface(&root).and_then(|id| self.oppas.overlay_output_for(id)))
            {
                self.oppas.queue_redraw(&output);
            }
        }

        self.oppas.popups.commit(surface);
        if let Some(popup) = self.oppas.popups.find_popup(surface) {
            if let PopupKind::Xdg(xdg) = &popup
                && !xdg.is_initial_configure_sent()
                && let Err(err) = xdg.send_configure()
            {
                tracing::warn!("initial popup configure failed: {err}");
            }
            if let Ok(root) = find_popup_root_surface(&popup)
                && let Some(output) = self.oppas.output_for_root(&root)
            {
                self.oppas.queue_redraw(&output);
            }
        }

        self.layer_commit(surface);

        if matches!(&self.oppas.cursor_status, CursorImageStatus::Surface(s) if s == surface) {
            with_states(surface, |states| {
                let delta = states.cached_state.get::<SurfaceAttributes>().current().buffer_delta.take();
                if let Some(delta) = delta
                    && let Some(attrs) = states.data_map.get::<CursorImageSurfaceData>()
                {
                    attrs.lock().unwrap().hotspot -= delta;
                }
            });
            self.oppas.queue_redraw_pointer_output();
        }
        if self.oppas.dnd_icon.as_ref() == Some(surface) {
            self.oppas.queue_redraw_pointer_output();
        }
    }
}

fn has_buffer(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

impl State {
    fn toplevel_commit(&mut self, root: &WlSurface) {
        let lb = &mut self.oppas;
        if let Some(id) = lb.window_for_surface(root) {
            if !has_buffer(root) {
                // The client unmapped the window; it may map it again later.
                if let Some(window) = lb.unmap_window(id) {
                    lb.unmapped.push(Unmapped { window, target: None });
                }
                return;
            }
            if let Some(mapped) = lb.window_mut(id) {
                mapped.window.on_commit();
                mapped.commits = mapped.commits.wrapping_add(1);
            }
            return;
        }

        let Some(idx) = lb.unmapped.iter().position(|u| u.window.wl_surface().as_deref() == Some(root)) else {
            return;
        };
        let toplevel = lb.unmapped[idx].window.toplevel().unwrap().clone();
        if !toplevel.is_initial_configure_sent() {
            let window = lb.unmapped[idx].window.clone();
            let target = lb.resolve_map_target(&window);
            lb.configure_unmapped(&window, &target);
            toplevel.send_configure();
            lb.unmapped[idx].target = Some(target);
            return;
        }
        if has_buffer(root) {
            let unmapped = lb.unmapped.remove(idx);
            unmapped.window.on_commit();
            let target = match unmapped.target {
                Some(target) => target,
                None => lb.resolve_map_target(&unmapped.window),
            };
            lb.map_window(unmapped.window, target);
        }
    }

    fn layer_commit(&mut self, surface: &WlSurface) {
        let lb = &mut self.oppas;
        let Some(output) = lb
            .outputs
            .iter()
            .find(|o| {
                layer_map_for_output(&o.output)
                    .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
            .map(|o| o.output.clone())
        else {
            return;
        };
        let initial_configure_sent = with_states(surface, |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .map(|d| d.lock().unwrap().initial_configure_sent)
                .unwrap_or(true)
        });
        {
            let mut map = layer_map_for_output(&output);
            map.arrange();
            if !initial_configure_sent
                && let Some(layer) = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            {
                layer.layer_surface().send_configure();
            }
        }
        lb.update_work_area(&output);
        lb.queue_redraw(&output);
    }
}
