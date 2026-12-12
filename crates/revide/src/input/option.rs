//! AppKit handles dead keys before egui receives key events. Apply the
//! layout's unmodified character to Option chords locally, as winit's
//! OptionAsAlt setting would. eframe does not expose that window attribute.
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags as Flags};
use std::ptr::NonNull;

pub(super) struct OptionFilter(Retained<AnyObject>);

fn shortcut(key: &NSEvent) -> Option<Retained<NSEvent>> {
    let flags = key.modifierFlags();
    if !flags.contains(Flags::Option) || flags.intersects(Flags::Control | Flags::Command) {
        return None;
    }
    let text = key.charactersIgnoringModifiers()?;
    NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        key.r#type(),
        key.locationInWindow(),
        flags,
        key.timestamp(),
        key.windowNumber(),
        None,
        &text,
        &text,
        key.isARepeat(),
        key.keyCode(),
    )
}

impl OptionFilter {
    pub(super) fn install() -> Option<Self> {
        let handler = RcBlock::new(|event: NonNull<NSEvent>| {
            // SAFETY: AppKit passes a live key event for this callback only.
            let key = unsafe { event.as_ref() };
            // Settings text fields need native accents even when the editor
            // maps Option to Alt. Never rewrite windowless events.
            if key.modifierFlags().contains(Flags::Option)
                && MainThreadMarker::new()
                    .and_then(|mtm| key.window(mtm))
                    .is_none_or(|window| window.title().to_string() == crate::dialog::TITLE)
            {
                return event.as_ptr();
            }
            shortcut(key).map_or(event.as_ptr(), Retained::autorelease_ptr)
        });
        // SAFETY: the local handler returns the same event or an autoreleased
        // replacement. It never observes events from another application.
        unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown | NSEventMask::KeyUp,
                &handler,
            )
        }
        .map(Self)
    }
}

impl Drop for OptionFilter {
    fn drop(&mut self) {
        // SAFETY: this is the token returned by addLocalMonitor, removed once.
        unsafe { NSEvent::removeMonitor(&self.0) }
    }
}

#[test]
fn option_shortcuts_keep_the_base_character_and_modifiers() {
    use objc2_app_kit::NSEventType;
    use objc2_foundation::NSString;
    // Construct local value objects only. No events are posted to the OS.
    let event = |typed: &str, base: &str, flags: Flags, code: u16| {
        NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,Default::default(),flags,0.,0,None,
            &NSString::from_str(typed),&NSString::from_str(base),false,code,
        ).unwrap()
    };
    for (typed, base, code) in [("å", "a", 0), ("", "e", 14)] {
        let key = shortcut(&event(typed, base, Flags::Option, code)).unwrap();
        assert_eq!(key.characters().unwrap().to_string(), base);
        assert!(key.modifierFlags().contains(Flags::Option));
        assert_eq!(key.keyCode(), code);
    }
    for flags in [
        Flags::empty(),
        Flags::Option | Flags::Command,
        Flags::Option | Flags::Control,
    ] {
        assert!(shortcut(&event("å", "a", flags, 0)).is_none());
    }
}
