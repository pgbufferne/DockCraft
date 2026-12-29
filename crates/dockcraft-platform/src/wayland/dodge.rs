//! Client du protocole privé `dockcraft_dock_v1` (dockcraft-wm) : le dock déclare son rectangle, le compositeur répond
//! « recouvert » ou non. Global absent : rien n'est créé et le comportement standard reste en place.

use super::layout::{self, Rect};
use super::shared::{Inner, Shared};
use super::state::{Marker, State};
use smithay_client_toolkit::reexports::client::protocol::wl_output::WlOutput;
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};

#[allow(non_upper_case_globals, non_camel_case_types, unused_imports, clippy::all)]
pub mod protocol {
    use smithay_client_toolkit::reexports::client as wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use smithay_client_toolkit::reexports::client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/dockcraft-dock-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/dockcraft-dock-v1.xml");
}

pub use protocol::zdockcraft_dock_manager_v1::ZdockcraftDockManagerV1;
use protocol::zdockcraft_dock_surface_v1::{self as surface_proto, Mode, ZdockcraftDockSurfaceV1};

/// Déclaration du dock auprès du compositeur.
pub struct DockZone {
    proxy: ZdockcraftDockSurfaceV1,
    output: WlOutput,
    /// Dernier rectangle envoyé (logique, relatif à la sortie).
    sent: Option<Rect>,
    /// Dernière réponse ; `None` tant que le compositeur n'a rien dit.
    pub obscured: Option<bool>,
}

/// Aligne la déclaration sur l'état du dock : (re)création au changement de sortie, retrait avec le dock, envoi du
/// rectangle seulement s'il change. Le rectangle est celui de la surface **affichée** : il ne dépend pas du masquage.
pub fn sync(sh: &mut Shared, inner: &Inner) {
    let Some(manager) = &inner.dodge_manager else { return };
    let target = sh.dock.as_ref().filter(|d| d.configured.is_some()).zip(sh.dock_output()).map(|(d, o)| {
        let local = Rect::new(0, 0, o.logical.w, o.logical.h);
        let surface = layout::surface_rect(local, d.edge, d.margin, d.size());
        let rect = match d.dodge_rect {
            Some(band) => Rect::new(surface.x + band.x, surface.y + band.y, band.w, band.h),
            None => surface,
        };
        (o.wl.clone(), rect)
    });

    if sh.zone.as_ref().is_some_and(|z| target.as_ref().is_none_or(|(o, _)| o != &z.output))
        && let Some(z) = sh.zone.take()
    {
        z.proxy.destroy();
    }
    let Some((output, rect)) = target else { return };
    let zone = sh.zone.get_or_insert_with(|| DockZone { proxy: manager.get_dock_surface(&output, &inner.qh, Marker), output, sent: None, obscured: None });
    if zone.sent != Some(rect) {
        // Le masquage intelligent de DockCraft ne regarde que la fenêtre active.
        zone.proxy.set_geometry(rect.x, rect.y, rect.w, rect.h, Mode::IntellihideActive);
        zone.sent = Some(rect);
    }

}



/// `active_geometry` à publier. La réponse du compositeur fait foi : recouvert → la sortie du dock entière (l'UI
/// constate alors le chevauchement sans rien connaître du protocole), sinon `None`. Sans réponse : repli `standard`.
pub fn overlap_geometry<T>(obscured: Option<bool>, dock_output: Option<T>, standard: Option<T>) -> Option<T> {
    match obscured {
        Some(true) => dock_output,
        Some(false) => None,
        None => standard,
    }
}

impl Dispatch<ZdockcraftDockManagerV1, Marker> for State {
    fn event(_: &mut Self, _: &ZdockcraftDockManagerV1, _: <ZdockcraftDockManagerV1 as smithay_client_toolkit::reexports::client::Proxy>::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<ZdockcraftDockSurfaceV1, Marker> for State {
    fn event(state: &mut Self, proxy: &ZdockcraftDockSurfaceV1, event: surface_proto::Event, _: &Marker, _: &Connection, _: &QueueHandle<Self>) {
        let surface_proto::Event::Obscured { hidden } = event;
        if let Some(zone) = state.inner.lock().zone.as_mut().filter(|z| &z.proxy == proxy) {
            zone.obscured = Some(hidden != 0);
        }
        state.schedule_flush();
    }
}

#[cfg(test)]
mod tests {
    use super::overlap_geometry;

    #[test]
    fn the_compositor_answer_wins_over_the_standard_fallback() {
        assert_eq!(overlap_geometry(Some(true), Some(1), None), Some(1));
        assert_eq!(overlap_geometry(Some(false), Some(1), Some(2)), None);
        assert_eq!(overlap_geometry(None, Some(1), Some(2)), Some(2));
    }
}
