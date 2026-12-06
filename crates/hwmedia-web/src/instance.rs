use std::marker::PhantomData;

use hwmedia_core::{Error, Event, FlushId, Instance, SubmitError};
use js_sys::Promise;
use wasm_bindgen::JsValue;

use crate::shared::{self, Handle, Local};

pub trait Engine<I> {
    fn feed(&mut self, input: &I) -> Result<(), JsValue>;
    fn queue_size(&self) -> u32;
    fn flush(&self) -> Promise;
    fn close(&self);
}

pub type Build<O, E> = Box<dyn Fn(&Handle<O>, u64) -> hwmedia_core::Result<E>>;

struct Inner<I, O, E: Engine<I>> {
    handle: Handle<O>,
    engine: E,
    build: Build<O, E>,
    is_key: Option<fn(&I) -> bool>,
    needs_key: bool,
}

pub struct WebInstance<I, O, E: Engine<I>> {
    inner: Local<Inner<I, O, E>>,
    _marker: PhantomData<fn(I) -> O>,
}

impl<I, O, E: Engine<I>> WebInstance<I, O, E> {
    pub fn open(build: Build<O, E>, is_key: Option<fn(&I) -> bool>) -> hwmedia_core::Result<Self> {
        let handle = shared::new_handle::<O>();
        let engine = build(&handle, 0)?;
        Ok(Self {
            inner: Local(Inner {
                handle,
                engine,
                build,
                is_key,
                needs_key: is_key.is_some(),
            }),
            _marker: PhantomData,
        })
    }
}

impl<I: 'static, O: 'static, E: Engine<I> + 'static> Instance for WebInstance<I, O, E> {
    type Input = I;
    type Output = O;

    fn submit(&mut self, input: I) -> Result<(), SubmitError<I>> {
        let inner = &mut self.inner.0;
        let input = shared::gate(&inner.handle, inner.engine.queue_size(), input)?;
        if let Some(is_key) = inner.is_key {
            if inner.needs_key && !is_key(&input) {
                return Err(SubmitError::Failed(
                    Error::invalid_state("a decoder needs a key chunk first"),
                    input,
                ));
            }
        }
        match inner.engine.feed(&input) {
            Ok(()) => {
                if inner.is_key.is_some() {
                    inner.needs_key = false;
                }
                Ok(())
            }
            Err(e) => Err(SubmitError::Failed(shared::js_error(&e), input)),
        }
    }

    fn poll(&mut self) -> Option<Event<O>> {
        shared::poll(&self.inner.handle)
    }

    fn flush(&mut self) -> hwmedia_core::Result<FlushId> {
        let inner = &self.inner.0;
        shared::ensure_open(&inner.handle)?;
        let promise = inner.engine.flush();
        let id = shared::begin_flush(&inner.handle, async move {
            wasm_bindgen_futures::JsFuture::from(promise)
                .await
                .map(|_| ())
                .map_err(|e| shared::js_message(&e))
        })?;
        self.inner.needs_key = self.inner.is_key.is_some();
        Ok(id)
    }

    fn reset(&mut self) -> hwmedia_core::Result<()> {
        let inner = &mut self.inner.0;
        shared::clear_for_reset(&inner.handle)?;
        inner.engine.close();
        let epoch = inner.handle.borrow().epoch;
        inner.engine = (inner.build)(&inner.handle, epoch)?;
        inner.needs_key = inner.is_key.is_some();
        Ok(())
    }

    fn close(&mut self) {
        if shared::mark_closed(&self.inner.handle) {
            self.inner.engine.close();
        }
    }
}

impl<I, O, E: Engine<I>> Drop for WebInstance<I, O, E> {
    fn drop(&mut self) {
        if shared::mark_closed(&self.inner.handle) {
            self.inner.engine.close();
        }
    }
}
