use std::cell::RefCell;
use std::io;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{
    AnyThread as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBitmapFormat,
    NSBitmapImageRep, NSDeviceRGBColorSpace, NSImage, NSMenu, NSMenuItem, NSPasteboard,
    NSPasteboardTypeString, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSObject, NSObjectProtocol, NSSize, NSString, NSTimer};

use crate::{Bar, Entry, Glyph, Shared, Tray, Updates, View, Work, choose_aside, start_work};

const SIDE_POINTS: f64 = 18.;
const SIDE_PIXELS: u32 = 36;
const REFRESH_SECONDS: f64 = 0.5;

struct Ivars {
    tray: Tray,
    shared: Arc<Shared>,
    item: Retained<NSStatusItem>,
    shown: RefCell<Option<View>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PaneflowTray"]
    #[ivars = Ivars]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSApplicationDelegate for Target {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopened(&self, _application: &NSApplication, _visible: bool) -> bool {
            let tray = &self.ivars().tray;
            choose_aside(&tray.choose, tray.primary);
            false
        }
    }

    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, sender: &NSMenuItem) {
            if let Ok(id) = u32::try_from(sender.tag()) {
                choose_aside(&self.ivars().tray.choose, id);
            }
        }

        #[unsafe(method(refresh:))]
        fn refresh(&self, _timer: Option<&NSTimer>) {
            self.show();
        }
    }
);

impl Target {
    fn new(ivars: Ivars, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }

    fn show(&self) {
        let main = self.mtm();
        let state = self.ivars();
        if state.shared.is_leaving() {
            NSStatusBar::systemStatusBar().removeStatusItem(&state.item);
            NSApplication::sharedApplication(main).terminate(None);
            return;
        }
        let view = state.shared.view();
        if state.shown.borrow().as_ref() == Some(&view) {
            return;
        }
        if let Some(button) = state.item.button(main) {
            let glyph = state.shown.borrow().as_ref().map(|shown| shown.glyph);
            if glyph != Some(view.glyph)
                && let Some(image) = self.image(view.glyph)
            {
                button.setImage(Some(&image));
            }
            button.setToolTip(Some(&NSString::from_str(&view.tooltip)));
        }
        state.item.setMenu(Some(&self.menu(&view, main)));
        *state.shown.borrow_mut() = Some(view);
    }

    fn menu(&self, view: &View, main: MainThreadMarker) -> Retained<NSMenu> {
        let menu = NSMenu::new(main);
        menu.setAutoenablesItems(false);
        for entry in &view.entries {
            let item = match entry {
                Entry::Separator => NSMenuItem::separatorItem(main),
                Entry::Text(label) => {
                    let item = NSMenuItem::new(main);
                    item.setTitle(&NSString::from_str(label));
                    item.setEnabled(false);
                    item
                }
                Entry::Choice { label, id } => {
                    let item = NSMenuItem::new(main);
                    item.setTitle(&NSString::from_str(label));
                    item.setTag(*id as isize);
                    let target: &AnyObject = self;
                    unsafe {
                        item.setTarget(Some(target));
                        item.setAction(Some(sel!(choose:)));
                    }
                    item
                }
            };
            menu.addItem(&item);
        }
        menu
    }

    fn image(&self, glyph: Glyph) -> Option<Retained<NSImage>> {
        let pixels = (self.ivars().tray.paint)(glyph, Bar::Light, SIDE_PIXELS)?;
        let side = pixels.side as isize;
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bitmapFormat_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                side,
                side,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                NSBitmapFormat::AlphaNonpremultiplied,
                side * 4,
                32,
            )
        }?;
        let target = bitmap.bitmapData();
        let room = usize::try_from(bitmap.bytesPerRow() * bitmap.pixelsHigh()).ok()?;
        if target.is_null() || room != pixels.rgba.len() {
            return None;
        }
        unsafe { target.copy_from_nonoverlapping(pixels.rgba.as_ptr(), room) };
        let size = NSSize::new(SIDE_POINTS, SIDE_POINTS);
        let image = NSImage::initWithSize(NSImage::alloc(), size);
        image.addRepresentation(&bitmap);
        image.setTemplate(true);
        Some(image)
    }
}

pub(crate) fn run(tray: Tray, work: Work) -> io::Result<()> {
    let main = MainThreadMarker::new()
        .ok_or_else(|| io::Error::other("the menu bar icon needs the main thread"))?;
    let application = NSApplication::sharedApplication(main);
    application.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let shared = Shared::new(tray.view.clone());
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let target = Target::new(
        Ivars {
            tray,
            shared: Arc::clone(&shared),
            item,
            shown: RefCell::new(None),
        },
        main,
    );
    application.setDelegate(Some(ProtocolObject::from_ref(&*target)));
    target.show();
    let _timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            REFRESH_SECONDS,
            &target,
            sel!(refresh:),
            None,
            true,
        )
    };
    start_work(
        work,
        Updates {
            shared,
            wake: Box::new(|| {}),
        },
    )?;
    application.run();
    Ok(())
}

pub fn copy_text(text: &str) -> io::Result<()> {
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    let kept =
        board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
    if kept {
        Ok(())
    } else {
        Err(io::Error::other("the clipboard refused the text"))
    }
}
