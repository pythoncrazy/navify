use std::{marker::PhantomData, ops::Deref};

use smithay_client_toolkit::reexports::client::{Dispatch, Proxy};

#[derive(Debug)]
pub struct WlTyped<I, DATA>(I, PhantomData<DATA>);

impl<I, DATA> WlTyped<I, DATA>
where
    I: Proxy,
    DATA: Send + Sync + 'static,
{
    #[allow(clippy::extra_unused_type_parameters)]
    pub fn wrap<STATE>(i: I) -> Self
    where
        STATE: Dispatch<I, DATA>,
    {
        Self(i, PhantomData)
    }

    pub fn inner(&self) -> &I {
        &self.0
    }
}

impl<I, D> Deref for WlTyped<I, D> {
    type Target = I;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
