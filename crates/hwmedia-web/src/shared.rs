use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;

use hwmedia_core::{Error, Event, FlushId, OutputFormat, SubmitError};

use crate::queue::{EventQueue, Ticket};

pub const INPUT_LIMIT: u32 = 8;
pub const OUTPUT_LIMIT: usize = 16;

pub struct Local<T>(pub T);

unsafe impl<T> Send for Local<T> {}
unsafe impl<T> Sync for Local<T> {}

impl<T> std::ops::Deref for Local<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> std::ops::DerefMut for Local<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

pub struct Shared<O> {
    pub queue: EventQueue<O>,
    pub error: Option<Error>,
    pub closed: bool,
    pub epoch: u64,
    pub next_flush: u64,
    pub format: Option<OutputFormat>,
}

pub type Handle<O> = Rc<RefCell<Shared<O>>>;

pub fn new_handle<O>() -> Handle<O> {
    Rc::new(RefCell::new(Shared {
        queue: EventQueue::new(),
        error: None,
        closed: false,
        epoch: 0,
        next_flush: 1,
        format: None,
    }))
}

pub fn gate<O, T>(
    handle: &Handle<O>,
    browser_queue: u32,
    input: T,
) -> Result<T, SubmitError<T>> {
    let shared = handle.borrow();
    if shared.closed {
        return Err(SubmitError::Failed(
            Error::invalid_state("the instance is closed"),
            input,
        ));
    }
    if let Some(error) = &shared.error {
        return Err(SubmitError::Failed(error.clone(), input));
    }
    if browser_queue >= INPUT_LIMIT || shared.queue.len() >= OUTPUT_LIMIT {
        return Err(SubmitError::Full(input));
    }
    drop(shared);
    Ok(input)
}

pub fn ensure_open<O>(handle: &Handle<O>) -> hwmedia_core::Result<()> {
    if handle.borrow().closed {
        Err(Error::invalid_state("the instance is closed"))
    } else {
        Ok(())
    }
}

pub fn deliver<O>(handle: &Handle<O>, output: O, format: Option<OutputFormat>) {
    let mut shared = handle.borrow_mut();
    if shared.closed {
        return;
    }
    if let Some(format) = format {
        if shared.format.as_ref() != Some(&format) {
            shared.format = Some(format.clone());
            shared.queue.push(Event::FormatChanged(format));
        }
    }
    shared.queue.push(Event::Output(output));
}

pub fn reserve<O>(handle: &Handle<O>, format: Option<OutputFormat>) -> (Ticket, u64) {
    let mut shared = handle.borrow_mut();
    if let Some(format) = format {
        if shared.format.as_ref() != Some(&format) {
            shared.format = Some(format.clone());
            shared.queue.push(Event::FormatChanged(format));
        }
    }
    let ticket = shared.queue.reserve();
    (ticket, shared.epoch)
}

pub fn fill<O>(handle: &Handle<O>, ticket: Ticket, epoch: u64, result: hwmedia_core::Result<O>) {
    let mut shared = handle.borrow_mut();
    if shared.closed || shared.epoch != epoch {
        return;
    }
    match result {
        Ok(output) => {
            shared.queue.fill(ticket, Event::Output(output));
        }
        Err(error) => {
            shared.queue.cancel(ticket);
            shared.error.get_or_insert_with(|| error.clone());
            shared.queue.push(Event::Error(error));
        }
    }
}

pub fn fail<O>(handle: &Handle<O>, error: Error) {
    let mut shared = handle.borrow_mut();
    if shared.closed || shared.error.is_some() {
        return;
    }
    shared.error = Some(error.clone());
    shared.queue.push(Event::Error(error));
}

pub fn poll<O>(handle: &Handle<O>) -> Option<Event<O>> {
    let mut shared = handle.borrow_mut();
    if shared.closed {
        return None;
    }
    shared.queue.pop()
}

pub fn begin_flush<O: 'static>(
    handle: &Handle<O>,
    promise: impl Future<Output = Result<(), String>> + 'static,
) -> hwmedia_core::Result<FlushId> {
    let (id, epoch) = {
        let mut shared = handle.borrow_mut();
        if shared.closed {
            return Err(Error::invalid_state("the instance is closed"));
        }
        if let Some(error) = &shared.error {
            return Err(error.clone());
        }
        let id = FlushId(shared.next_flush);
        shared.next_flush += 1;
        (id, shared.epoch)
    };
    let handle = handle.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let outcome = promise.await;
        let mut shared = handle.borrow_mut();
        if shared.closed || shared.epoch != epoch {
            return;
        }
        match outcome {
            Ok(()) => {
                shared.queue.push(Event::Flushed(id));
                shared.queue.push(Event::NeedMoreInput);
            }
            Err(message) => {
                let error = Error::platform(0, message);
                shared.error.get_or_insert_with(|| error.clone());
                shared.queue.push(Event::Error(error));
            }
        }
    });
    Ok(id)
}

pub fn clear_for_reset<O>(handle: &Handle<O>) -> hwmedia_core::Result<()> {
    let mut shared = handle.borrow_mut();
    if shared.closed {
        return Err(Error::invalid_state("the instance is closed"));
    }
    shared.queue.clear();
    shared.error = None;
    shared.epoch += 1;
    Ok(())
}

pub fn mark_closed<O>(handle: &Handle<O>) -> bool {
    let mut shared = handle.borrow_mut();
    if shared.closed {
        return false;
    }
    shared.closed = true;
    shared.queue.clear();
    true
}

pub fn js_message(value: &wasm_bindgen::JsValue) -> String {
    if let Some(text) = value.as_string() {
        return text;
    }
    let name = js_sys::Reflect::get(value, &"name".into())
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let message = js_sys::Reflect::get(value, &"message".into())
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    if name.is_empty() && message.is_empty() {
        format!("{value:?}")
    } else {
        format!("{name}: {message}")
    }
}

pub fn js_error(value: &wasm_bindgen::JsValue) -> Error {
    Error::platform(0, js_message(value))
}
