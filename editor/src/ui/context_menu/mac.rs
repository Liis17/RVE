use super::Entry;
use objc2::declare::ClassBuilder;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, Sel};
use objc2::{ClassType, msg_send_id, sel};
use objc2_app_kit::{NSEvent, NSMenu, NSMenuItem};
use objc2_foundation::{MainThreadMarker, NSString};
use std::cell::Cell;
use std::sync::OnceLock;

fn target_class() -> &'static AnyClass {
    static CLASS: OnceLock<&AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut class = ClassBuilder::new("RVEContextMenuTarget", NSObject::class()).unwrap();
        class.add_ivar::<Cell<isize>>("_choice");
        extern "C" fn choose(target: &AnyObject, _: Sel, sender: &NSMenuItem) {
            // SAFETY: only the items created below target this method.
            unsafe {
                target
                    .class()
                    .instance_variable("_choice")
                    .unwrap()
                    .load::<Cell<isize>>(target)
                    .set(sender.tag())
            }
        }
        // SAFETY: the selector has one object argument and returns void.
        unsafe { class.add_method(sel!(choose:), choose as extern "C" fn(_, _, _)) };
        class.register()
    })
}

fn build<T>(
    mtm: MainThreadMarker,
    target: &AnyObject,
    entries: Vec<Entry<T>>,
    actions: &mut Vec<T>,
) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    // SAFETY: the editor supplies all enabled states, and retains the target until tracking ends.
    unsafe {
        menu.setAutoenablesItems(false);
        let empty = NSString::from_str("");
        for entry in entries {
            let title = match &entry {
                Entry::Item(title, _) | Entry::Disabled(title, _) | Entry::Group(title, _) => {
                    *title
                }
                Entry::Separator => {
                    menu.addItem(&NSMenuItem::separatorItem(mtm));
                    continue;
                }
            };
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                None,
                &empty,
            );
            match entry {
                Entry::Item(_, value) => {
                    actions.push(value);
                    item.setTag(actions.len() as isize);
                    item.setTarget(Some(target));
                    item.setAction(Some(sel!(choose:)));
                }
                Entry::Disabled(_, reason) => {
                    item.setEnabled(false);
                    item.setToolTip(Some(&NSString::from_str(reason)));
                }
                Entry::Group(_, children) => {
                    item.setSubmenu(Some(&build(mtm, target, children, actions)))
                }
                Entry::Separator => unreachable!(),
            }
        }
    }
    menu
}

pub(super) fn show<T>(entries: Vec<Entry<T>>) -> Option<T> {
    let mtm = MainThreadMarker::new()?;
    // SAFETY: NSObject initializes the choice ivar to zero. AppKit tracks the menu
    // synchronously on the main thread. No Rust references escape to the action target.
    unsafe {
        let target: Retained<AnyObject> = msg_send_id![target_class(), new];
        let mut actions = Vec::new();
        let menu = build(mtm, &target, entries, &mut actions);
        menu.popUpMenuPositioningItem_atLocation_inView(None, NSEvent::mouseLocation(), None);
        let choice = target
            .class()
            .instance_variable("_choice")
            .unwrap()
            .load::<Cell<isize>>(&target)
            .get();
        (choice > 0).then(|| actions.swap_remove(choice as usize - 1))
    }
}
