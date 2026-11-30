//! Menu-bar (status bar) item. A custom NSView sits on top of the status item
//! button so files can be dragged straight onto the icon; clicking it opens
//! the menu.

use crate::sync::Engine;
use crate::Bridge;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, ProtocolObject};
use objc2::{define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSAutoresizingMaskOptions, NSDragOperation,
    NSDraggingInfo, NSEvent, NSImage, NSMenu, NSMenuItem, NSPasteboardTypeFileURL, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength, NSView,
};
use objc2_foundation::{ns_string, MainThreadMarker, NSArray, NSData, NSPoint, NSSize, NSString, NSURL};
use std::cell::RefCell;
use std::path::PathBuf;

pub struct Ivars {
    engine: Engine,
    bridge: Bridge,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct DropView;

    impl DropView {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            set_highlight(true);
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingExited:))]
        fn dragging_exited(&self, _sender: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
            set_highlight(false);
        }

        #[unsafe(method(prepareForDragOperation:))]
        fn prepare(&self, _sender: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            Bool::YES
        }

        #[unsafe(method(performDragOperation:))]
        fn perform(&self, sender: &ProtocolObject<dyn NSDraggingInfo>) -> Bool {
            set_highlight(false);
            let files = dragged_files(sender);
            if files.is_empty() {
                return Bool::NO;
            }
            self.ivars().engine.sync_files(files);
            Bool::YES
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            self.show_menu();
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {
            self.show_menu();
        }

        #[unsafe(method(openWindow:))]
        fn open_window(&self, _sender: Option<&AnyObject>) {
            show_main_window(&self.ivars().bridge, false);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            show_main_window(&self.ivars().bridge, true);
        }

        #[unsafe(method(chooseFiles:))]
        fn choose_files(&self, _sender: Option<&AnyObject>) {
            let mtm = self.mtm();
            NSApplication::sharedApplication(mtm).activate();
            if let Some(files) = rfd::FileDialog::new()
                .set_title("Escolha músicas para sincronizar")
                .add_filter("Áudio", crate::media::AUDIO_EXTENSIONS)
                .pick_files()
            {
                self.ivars().engine.sync_files(files);
            }
        }

        #[unsafe(method(importCd:))]
        fn import_cd(&self, _sender: Option<&AnyObject>) {
            let cd = self.ivars().engine.state.lock().unwrap().cd.clone();
            if let Some(cd) = cd {
                self.ivars().engine.import_cd(cd);
            }
        }

        #[unsafe(method(cancelSync:))]
        fn cancel_sync(&self, _sender: Option<&AnyObject>) {
            self.ivars().engine.cancel();
        }

        #[unsafe(method(ejectIpod:))]
        fn eject_ipod(&self, _sender: Option<&AnyObject>) {
            self.ivars().engine.eject_ipod();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            std::process::exit(0);
        }
    }
);

impl DropView {
    fn show_menu(&self) {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let (ipod_line, msg, cd, busy, progress, connected, cancelling) = {
            let s = self.ivars().engine.state.lock().unwrap();
            let ipod = match &s.ipod {
                Some(i) => format!("{} ({}) — {} livres", i.name, i.model, crate::ui::human_bytes(i.free)),
                None => "Nenhum iPod conectado".to_string(),
            };
            (ipod, s.message.clone(), s.cd.clone(), s.busy, s.progress(), s.ipod.is_some(), s.cancelling)
        };
        let add = |title: &str, action: Option<objc2::runtime::Sel>, enabled: bool| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    action,
                    ns_string!(""),
                )
            };
            unsafe { item.setTarget(Some(self)) };
            item.setEnabled(enabled);
            menu.addItem(&item);
        };
        add(&ipod_line, None, false);
        if busy {
            add(&format!("Sincronizando… {}/{}", progress.0, progress.1), None, false);
            add(if cancelling { "Cancelando…" } else { "Cancelar sincronização" }, Some(sel!(cancelSync:)), !cancelling);
        } else if !msg.is_empty() {
            add(&msg, None, false);
        }
        add("Arraste músicas para este ícone para sincronizar", None, false);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Abrir iSync", Some(sel!(openWindow:)), true);
        add("Escolher músicas…", Some(sel!(chooseFiles:)), true);
        if let Some(cd) = cd {
            add(&format!("Importar CD “{}”", cd.name), Some(sel!(importCd:)), !busy);
        }
        add("Ejetar iPod", Some(sel!(ejectIpod:)), connected && !busy);
        add("Configurações…", Some(sel!(openSettings:)), true);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Sair do iSync", Some(sel!(quit:)), true);
        let h = self.bounds().size.height;
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, h + 4.0), Some(self));
    }
}

fn dragged_files(sender: &ProtocolObject<dyn NSDraggingInfo>) -> Vec<PathBuf> {
    let pb = sender.draggingPasteboard();
    let mut out = Vec::new();
    let Some(items) = pb.pasteboardItems() else { return out };
    for item in items.iter() {
        let Some(s) = item.stringForType(unsafe { NSPasteboardTypeFileURL }) else { continue };
        if let Some(url) = NSURL::URLWithString(&s) {
            if let Some(path) = url.path() {
                out.push(PathBuf::from(path.to_string()));
            }
        }
    }
    out
}

thread_local! {
    static ITEM: RefCell<Option<(Retained<NSStatusItem>, Retained<DropView>)>> = const { RefCell::new(None) };
}

fn set_highlight(on: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    ITEM.with(|i| {
        if let Some((item, _)) = &*i.borrow() {
            if let Some(button) = item.button(mtm) {
                button.highlight(on);
            }
        }
    });
}

/// Ícone da barra de menus: o iPod com a roda de sincronização (imagem template,
/// o macOS pinta conforme o tema). Cai para o SF Symbol se o PNG falhar.
fn menubar_image() -> Option<Retained<NSImage>> {
    static PNG: &[u8] = include_bytes!("../assets/menubar-template@2x.png");
    let data = NSData::with_bytes(PNG);
    let img = NSImage::initWithData(NSImage::alloc(), &data)
        .or_else(|| NSImage::imageWithSystemSymbolName_accessibilityDescription(ns_string!("ipod"), Some(ns_string!("iSync"))))?;
    img.setSize(NSSize::new(18.0, 18.0));
    img.setTemplate(true);
    Some(img)
}

pub fn install(engine: Engine, bridge: Bridge) {
    let mtm = MainThreadMarker::new().expect("tray must be created on the main thread");
    let bar = NSStatusBar::systemStatusBar();
    let item = bar.statusItemWithLength(NSVariableStatusItemLength);
    let Some(button) = item.button(mtm) else { return };
    if let Some(img) = menubar_image() {
        button.setImage(Some(&img));
    }
    button.setToolTip(Some(ns_string!("iSync — arraste músicas aqui para enviar ao iPod")));

    let view = DropView::alloc(mtm).set_ivars(Ivars { engine: engine.clone(), bridge });
    let view: Retained<DropView> = unsafe { msg_send![super(view), initWithFrame: button.bounds()] };
    view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
    button.addSubview(&view);
    ITEM.with(|i| *i.borrow_mut() = Some((item, view)));

    engine.on_change(std::sync::Arc::new(move || {
        dispatch2::DispatchQueue::main().exec_async(refresh);
    }));
    refresh();
}

thread_local! {
    static QUESTION_SHOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn refresh() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    ITEM.with(|i| {
        let guard = i.borrow();
        let Some((item, view)) = &*guard else { return };
        let (busy, (done, total), question) = {
            let s = view.ivars().engine.state.lock().unwrap();
            (s.busy, s.progress(), s.podcast_question.is_some())
        };
        // Files dropped on the menu-bar icon may need the podcast question answered.
        if question && !QUESTION_SHOWN.with(|q| q.replace(true)) {
            show_main_window(&view.ivars().bridge, false);
        } else if !question {
            QUESTION_SHOWN.with(|q| q.set(false));
        }
        if let Some(button) = item.button(mtm) {
            let title = if busy && total > 0 { format!(" {done}/{total}") } else { String::new() };
            button.setTitle(&NSString::from_str(&title));
            // keep the drop view covering the (possibly resized) button
            view.setFrame(button.bounds());
        }
    });
}

pub fn show_main_window(bridge: &Bridge, settings: bool) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    if settings {
        bridge.open_settings.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    for w in app.windows().iter() {
        w.makeKeyAndOrderFront(None);
    }
    app.activate();
    if let Some(ctx) = bridge.ctx.lock().unwrap().as_ref() {
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Visible(true));
        ctx.request_repaint();
    }
}

pub fn hide_dock_icon() {
    let Some(mtm) = MainThreadMarker::new() else { return };
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}
