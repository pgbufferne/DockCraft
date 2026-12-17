// DockCraft Bridge — GNOME Shell 45+ (modules ES).
//
// GNOME n'expose ni layer-shell ni foreign-toplevel : une application ne peut pas lister les fenêtres
// Wayland des autres. Cette extension tourne *dans* le Shell et publie ce que le Dock doit connaître.
//
// Interface D-Bus : org.dockcraft.Shell1 sur /org/dockcraft/Shell (bus de session).
//   property ApiVersion (u)       2 : « scale » dans ListWindows, charge utile JSON pour ActiveGeometryChanged
//   ListWindows() -> s            JSON : tableau de fenêtres (voir _info)
//   Activate(t id) / Minimize(t id) / Close(t id)
//   signal WindowsChanged()       un changement de liste, de titre, d'état, de focus ou d'écrans (coalescé, 25 ms)
//   signal ActiveGeometryChanged(s)  JSON « {"frame":[x,y,w,h],"scale":n} » de la fenêtre active, ou « null »
//                                 (masquage intelligent). Pixels logiques ; « scale » = facteur de l'écran de la fenêtre.

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const API_VERSION = 2;
const COALESCE_MS = 25;

const IFACE = `
<node>
  <interface name="org.dockcraft.Shell1">
    <property name="ApiVersion" type="u" access="read"/>
    <method name="ListWindows"><arg type="s" direction="out" name="json"/></method>
    <method name="Activate"><arg type="t" direction="in" name="id"/></method>
    <method name="Minimize"><arg type="t" direction="in" name="id"/></method>
    <method name="Close"><arg type="t" direction="in" name="id"/></method>
    <signal name="WindowsChanged"/>
    <signal name="ActiveGeometryChanged"><arg type="s" name="rect"/></signal>
  </interface>
</node>`;

/** Fenêtres que le Dock doit montrer : « normales » ou dialogues, hors barre des tâches. */
function isListed(w) {
    const t = w.get_window_type();
    return (t === Meta.WindowType.NORMAL || t === Meta.WindowType.DIALOG || t === Meta.WindowType.MODAL_DIALOG) && !w.skip_taskbar;
}

export default class DockCraftBridge extends Extension {
    enable() {
        this._tracker = Shell.WindowTracker.get_default();
        this._signals = [];            // [objet, id]
        this._perWindow = new Map();   // Meta.Window -> [ids]
        this._pending = 0;
        this._geomWindow = null;
        this._geomIds = [];

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._dbus.export(Gio.DBus.session, '/org/dockcraft/Shell');
        this._ownerId = Gio.bus_own_name_on_connection(Gio.DBus.session, 'org.dockcraft.Shell', Gio.BusNameOwnerFlags.NONE, null, null);

        this._connect(global.display, 'window-created', (_d, w) => this._watch(w));
        this._connect(global.display, 'notify::focus-window', () => { this._followFocus(); this._changed(); });
        this._connect(global.workspace_manager, 'active-workspace-changed', () => this._changed());
        // Changement d'échelle ou de disposition des écrans : les « scale » / « frame » déjà publiés sont périmés.
        // (repli sur le backend si la méthode statique Meta.MonitorManager.get() est absente.)
        const monitors = Meta.MonitorManager.get?.() ?? global.backend.get_monitor_manager();
        this._connect(monitors, 'monitors-changed', () => { this._changed(); this._emitGeometry(); });
        for (const a of global.get_window_actors()) this._watch(a.meta_window);
        this._followFocus();
    }

    disable() {
        if (this._pending) GLib.source_remove(this._pending);
        this._pending = 0;
        for (const [obj, id] of this._signals) obj.disconnect(id);
        this._signals = [];
        for (const [w, ids] of this._perWindow) for (const id of ids) w.disconnect(id);
        this._perWindow.clear();
        this._unfollowGeometry();
        if (this._ownerId) Gio.bus_unown_name(this._ownerId);
        this._ownerId = 0;
        this._dbus?.unexport();
        this._dbus = null;
        this._tracker = null;
    }

    _connect(obj, name, cb) {
        this._signals.push([obj, obj.connect(name, cb)]);
    }

    _watch(w) {
        if (this._perWindow.has(w)) return;
        const ids = ['notify::title', 'notify::minimized', 'notify::demands-attention', 'notify::urgent', 'notify::skip-taskbar', 'workspace-changed']
            .map(s => w.connect(s, () => this._changed()));
        ids.push(w.connect('unmanaged', () => {
            this._perWindow.delete(w);
            this._changed();
        }));
        this._perWindow.set(w, ids);
        this._changed();
    }

    /** Un seul signal pour une rafale d'événements (un terminal qui change de titre 30 fois par seconde). */
    _changed() {
        if (this._pending || !this._dbus) return;
        this._pending = GLib.timeout_add(GLib.PRIORITY_DEFAULT, COALESCE_MS, () => {
            this._pending = 0;
            this._dbus?.emit_signal('WindowsChanged', null);
            return GLib.SOURCE_REMOVE;
        });
    }

    _followFocus() {
        this._unfollowGeometry();
        const w = global.display.focus_window;
        if (w && isListed(w)) {
            this._geomWindow = w;
            this._geomIds = ['position-changed', 'size-changed'].map(s => w.connect(s, () => this._emitGeometry()));
        }
        this._emitGeometry();
    }

    _unfollowGeometry() {
        if (this._geomWindow) for (const id of this._geomIds) this._geomWindow.disconnect(id);
        this._geomWindow = null;
        this._geomIds = [];
    }

    /** Facteur d'échelle de l'écran de la fenêtre (1 si la fenêtre n'a pas d'écran valide). */
    _scaleOf(w) {
        const m = w.get_monitor();
        return m >= 0 && m < global.display.get_n_monitors() ? global.display.get_monitor_scale(m) : 1;
    }

    _emitGeometry() {
        const w = this._geomWindow;
        let payload = 'null';
        if (w && !w.minimized) {
            const r = w.get_frame_rect();
            payload = JSON.stringify({frame: [r.x, r.y, r.width, r.height], scale: this._scaleOf(w)});
        }
        this._dbus?.emit_signal('ActiveGeometryChanged', new GLib.Variant('(s)', [payload]));
    }

    _windows() {
        return global.get_window_actors().map(a => a.meta_window).filter(isListed).sort((a, b) => a.get_stable_sequence() - b.get_stable_sequence());
    }

    _find(id) {
        return this._windows().find(w => w.get_id() === id) ?? null;
    }

    _info(w) {
        const app = this._tracker.get_window_app(w);
        const r = w.get_frame_rect();
        return {
            id: w.get_id(),
            title: w.get_title() ?? '',
            // Identifiant .desktop résolu par le Shell (plus fiable que WM_CLASS). Sans fichier .desktop correspondant,
            // le Shell invente un faux identifiant « window:N » : on le remplace par null (le Dock résoudra lui-même).
            app_id: app?.get_app_info() ? app.get_id() : null,
            app_name: app?.get_app_info() ? app.get_name() : null,
            wm_class: w.get_wm_class(),
            wm_instance: w.get_wm_class_instance(),
            gtk_app_id: w.get_gtk_application_id(),
            pid: w.get_pid(),
            minimized: w.minimized,
            focused: w.has_focus(),
            attention: w.demands_attention || w.urgent,
            workspace: w.is_on_all_workspaces() ? -1 : (w.get_workspace()?.index() ?? -1),
            frame: [r.x, r.y, r.width, r.height],
            wayland: w.get_client_type() === Meta.WindowClientType.WAYLAND,
            monitor: w.get_monitor(),
            scale: this._scaleOf(w),
        };
    }

    // ── méthodes D-Bus ──────────────────────────────────────────────────────────
    get ApiVersion() {
        return API_VERSION;
    }

    ListWindows() {
        return JSON.stringify(this._windows().map(w => this._info(w)));
    }

    Activate(id) {
        const w = this._find(id);
        if (w) Main.activateWindow(w);       // change de bureau et désiconifie si besoin
    }

    Minimize(id) {
        this._find(id)?.minimize();
    }

    Close(id) {
        this._find(id)?.delete(global.get_current_time());
    }
}
