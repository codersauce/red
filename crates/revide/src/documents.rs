//! Finder sends an Open Documents event, including on cold start. Register
//! before winit runs, without replacing winit's NSApplication delegate.
use eframe::egui::Context;
use objc2::{
    define_class, msg_send, rc::Retained, sel, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::NSApplicationWillFinishLaunchingNotification;
use objc2_core_services::{kAEOpenDocuments, kCoreEventClass, keyDirectObject};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSNotification, NSNotificationCenter, NSObject,
};
use std::cell::{OnceCell, RefCell};

#[derive(Default)]
pub struct Queue {
    ctx: OnceCell<Context>,
    paths: RefCell<Vec<String>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "RevideDocumentEvents"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Queue]
    pub struct Documents;

    impl Documents {
        #[unsafe(method(revideWillLaunch:))]
        fn will_launch(&self, _notification:&NSNotification) {
            // SAFETY: the selector below accepts the two Apple event descriptors.
            unsafe {
                NSAppleEventManager::sharedAppleEventManager().setEventHandler_andSelector_forEventClass_andEventID(
                    self,sel!(revideOpen:reply:),kCoreEventClass,kAEOpenDocuments);
            }
        }

        #[unsafe(method(revideOpen:reply:))]
        fn open(&self, event:&NSAppleEventDescriptor, _reply:Option<&NSAppleEventDescriptor>){
            let Some(items)=event.paramDescriptorForKeyword(keyDirectObject) else{return};
            self.ivars().paths.borrow_mut().extend(file_paths(&items));
            if let Some(ctx)=self.ivars().ctx.get(){ctx.request_repaint_of(eframe::egui::ViewportId::ROOT);}
        }
    }
);

fn file_paths(items: &NSAppleEventDescriptor) -> Vec<String> {
    // Apple event lists use one-based indices. Keep filenames as data.
    (1..=items.numberOfItems())
        .filter_map(|i| {
            let url = items.descriptorAtIndex(i)?.fileURLValue()?;
            if !url.isFileURL() {
                return None;
            }
            let path = url.path()?.to_string();
            std::path::Path::new(&path).is_absolute().then_some(path)
        })
        .collect()
}

impl Documents {
    pub fn register() -> Retained<Self> {
        let mtm = MainThreadMarker::new().expect("register Finder on main thread");
        let this = mtm.alloc::<Self>().set_ivars(Queue::default());
        // SAFETY: Documents has an NSObject superclass and implements this
        // notification selector. The app holds the observer for its lifetime.
        unsafe {
            let this: Retained<Self> = msg_send![super(this), init];
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &this,
                sel!(revideWillLaunch:),
                Some(NSApplicationWillFinishLaunchingNotification),
                None,
            );
            this
        }
    }

    pub fn pending(&self) -> bool {
        !self.ivars().paths.borrow().is_empty()
    }

    pub fn take(&self, ctx: &Context) -> Vec<String> {
        self.ivars().ctx.get_or_init(|| ctx.clone());
        self.ivars().paths.take()
    }
}

#[test]
fn finder_keeps_spaces_and_command_characters_in_paths() {
    use objc2_foundation::{NSString, NSURL};
    let list = NSAppleEventDescriptor::listDescriptor();
    // Finder returns decomposed Unicode on macOS. Verify the resolved files,
    // including their order, rather than the normalization of the spelling.
    let dir = tempfile::tempdir().unwrap();
    let files = ["a test.md", "á | q!.rs"];
    for name in files {
        let path = dir.path().join(name);
        std::fs::write(&path, name).unwrap();
        let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()));
        list.insertDescriptor_atIndex(&NSAppleEventDescriptor::descriptorWithFileURL(&url), 0);
    }
    assert_eq!(
        file_paths(&list)
            .into_iter()
            .map(|p| std::fs::read_to_string(p).unwrap())
            .collect::<Vec<_>>(),
        files
    );
}
