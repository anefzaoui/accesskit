// Copyright 2026 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

//! UI Automation refuses a property it doesn't know, and an old version knows fewer. None of
//! these tests shows its window.

use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, Node, NodeId, Rect, Role, TreeId, TreeInfo,
    TreeUpdate,
};
use accesskit_consumer::Tree;
use std::sync::{Arc, Mutex};
use windows as Windows;
use windows::{
    Win32::{
        Foundation::E_INVALIDARG,
        System::Variant::{VARIANT, VT_BSTR},
        UI::{Accessibility::*, WindowsAndMessaging::DestroyWindow},
    },
    core::*,
};

use super::{ActionHandlerWrapper, Scope};
use crate::{QueuedEvents, context::Context, util::QueuedEvent};

const WINDOW_ID: NodeId = NodeId(0);
const BUTTON_ID: NodeId = NodeId(1);

fn tree(label: &str) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    root.set_children(vec![BUTTON_ID]);
    let mut button = Node::new(Role::Button);
    button.set_label(label);
    button.set_bounds(Rect::new(0.0, 0.0, 10.0, 10.0));
    TreeUpdate {
        nodes: vec![(WINDOW_ID, root), (BUTTON_ID, button)],
        tree: Some(TreeInfo::new(WINDOW_ID)),
        tree_id: TreeId::ROOT,
        focus: WINDOW_ID,
    }
}

struct Handler;

impl ActionHandler for Handler {
    fn do_action(&mut self, _request: ActionRequest) {}
}

impl ActivationHandler for Handler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(tree("0"))
    }
}

/// The names a UI Automation client is told of, in order.
#[implement(Windows::Win32::UI::Accessibility::IUIAutomationPropertyChangedEventHandler)]
struct NameListener(Arc<Mutex<Vec<String>>>);

impl IUIAutomationPropertyChangedEventHandler_Impl for NameListener_Impl {
    fn HandlePropertyChangedEvent(
        &self,
        _sender: Ref<IUIAutomationElement>,
        property: UIA_PROPERTY_ID,
        value: &VARIANT,
    ) -> Result<()> {
        assert_eq!(UIA_NamePropertyId, property);
        let value = unsafe { &value.Anonymous.Anonymous };
        assert_eq!(VT_BSTR, value.vt);
        let name = unsafe { &value.Anonymous.bstrVal };
        self.0.lock().unwrap().push(name.to_string());
        Ok(())
    }
}

/// Runs `f` while a UI Automation client listens for name changes in the window.
fn with_listener(f: impl FnOnce(&Scope, &Mutex<Vec<String>>) -> Result<()>) -> Result<()> {
    super::scope("Refused events test", Handler, Handler, |s| {
        let root = unsafe { s.uia.ElementFromHandle(s.window.0) }?;
        let names = Arc::new(Mutex::new(Vec::new()));
        let listener: IUIAutomationPropertyChangedEventHandler =
            NameListener(Arc::clone(&names)).into();
        unsafe {
            s.uia.AddPropertyChangedEventHandlerNativeArray(
                &root,
                TreeScope_Subtree,
                None,
                &listener,
                &[UIA_NamePropertyId],
            )
        }?;
        let result = f(s, &names);
        unsafe { s.uia.RemovePropertyChangedEventHandler(&root, &listener) }?;
        result
    })
}

fn element_of(events: &QueuedEvents) -> IRawElementProviderSimple {
    match &events.0[0] {
        QueuedEvent::Simple { element, .. } | QueuedEvent::PropertyChanged { element, .. } => {
            element.clone()
        }
    }
}

fn unknown_property(element: &IRawElementProviderSimple, id: i32) -> QueuedEvent {
    QueuedEvent::PropertyChanged {
        element: element.clone(),
        property_id: UIA_PROPERTY_ID(id),
        old_value: VARIANT::from(1),
        new_value: VARIANT::from(2),
    }
}

/// The names the listener heard, once `count` came (they come from UI Automation's own threads).
fn heard(names: &Mutex<Vec<String>>, count: usize) -> Vec<String> {
    for _ in 0..500 {
        if names.lock().unwrap().len() >= count {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    names.lock().unwrap().clone()
}

#[test]
fn a_refused_property_leaves_the_others() -> Result<()> {
    with_listener(|s, names| {
        s.raise_on_window_thread(|adapter| {
            let mut events = adapter.update_if_active(|| tree("1")).unwrap();
            let element = element_of(&events);
            // What this test rests on: an id UI Automation doesn't know is refused.
            let refused = unsafe {
                UiaRaiseAutomationPropertyChangedEvent(
                    &element,
                    UIA_PROPERTY_ID(39999),
                    &VARIANT::from(1),
                    &VARIANT::from(2),
                )
            };
            assert_eq!(E_INVALIDARG, refused.unwrap_err().code());
            // Before the name's change, and after it.
            events.0.insert(0, unknown_property(&element, 39998));
            events.0.push(unknown_property(&element, 39997));
            events
        });
        s.raise_on_window_thread(|adapter| {
            let mut events = adapter.update_if_active(|| tree("2")).unwrap();
            let element = element_of(&events);
            events.0.insert(0, unknown_property(&element, 39998));
            events
        });
        assert_eq!(["1", "2"], *heard(names, 2));
        Ok(())
    })
}

#[test]
fn a_property_refused_for_its_values_is_still_raised_with_others() -> Result<()> {
    with_listener(|s, names| {
        s.raise_on_window_thread(|adapter| {
            let events = adapter.update_if_active(|| tree("1")).unwrap();
            // A name that is a number: refused with the same code as an unknown id.
            QueuedEvents(vec![unknown_property(
                &element_of(&events),
                UIA_NamePropertyId.0,
            )])
        });
        s.raise_on_window_thread(|adapter| adapter.update_if_active(|| tree("2")).unwrap());
        assert_eq!(["2"], *heard(names, 1));
        Ok(())
    })
}

#[test]
fn an_element_whose_window_is_gone_has_no_place() -> Result<()> {
    let _lock_guard = super::MUTEX.lock();
    let window = super::create_window("Closed window test", Handler, Handler)?;
    let context = Context::new(
        window.into(),
        Tree::new(tree("0"), false),
        Arc::new(ActionHandlerWrapper::new(Handler)),
        false,
    );
    let id = context.read_tree().state().root().child_ids().next();
    let element: IRawElementProviderFragment = context
        .get_or_create_platform_node(id.unwrap())
        .into_interface();
    assert_eq!(10.0, unsafe { element.BoundingRectangle() }?.width);
    unsafe { DestroyWindow(window) }?;
    let error = unsafe { element.BoundingRectangle() }.unwrap_err();
    assert_eq!(UIA_E_ELEMENTNOTAVAILABLE, error.code().0 as u32);
    Ok(())
}
