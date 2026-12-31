//! The backdrop's colour. Glass picks up what is behind it, which a plain blur
//! washes out, so the backdrop is made more vivid. Composition's saturation
//! effect can only take colour away: here the grey picture is subtracted from
//! the backdrop instead, which adds it.

use std::cell::RefCell;

use windows::core::{implement, Error, Interface, Result, GUID, HSTRING, PCWSTR};
use windows::Foundation::{IPropertyValue, PropertyValue};
use windows::Graphics::Effects::{
    IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectSource_Impl, IGraphicsEffect_Impl,
};
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Direct2D::{CLSID_D2D1ArithmeticComposite, CLSID_D2D1Saturation};
use windows::Win32::System::WinRT::Graphics::Direct2D::{
    IGraphicsEffectD2D1Interop, IGraphicsEffectD2D1Interop_Impl, GRAPHICS_EFFECT_PROPERTY_MAPPING,
};
use windows::UI::Composition::{CompositionBrush, CompositionEffectSourceParameter, Compositor};

/// How much colour is added: 0.4 makes it two fifths stronger.
const VIVID: f32 = 0.4;

/// A built-in effect as Composition wants it described.
#[implement(IGraphicsEffect, IGraphicsEffectSource, IGraphicsEffectD2D1Interop)]
struct Effect {
    name: RefCell<HSTRING>,
    id: GUID,
    /// In the order of the effect's Direct2D properties.
    properties: Vec<IPropertyValue>,
    sources: Vec<IGraphicsEffectSource>,
}

impl IGraphicsEffectSource_Impl for Effect_Impl {}

impl IGraphicsEffect_Impl for Effect_Impl {
    fn Name(&self) -> Result<HSTRING> {
        Ok(self.name.borrow().clone())
    }

    fn SetName(&self, name: &HSTRING) -> Result<()> {
        *self.name.borrow_mut() = name.clone();
        Ok(())
    }
}

impl IGraphicsEffectD2D1Interop_Impl for Effect_Impl {
    fn GetEffectId(&self) -> Result<GUID> {
        Ok(self.id)
    }

    /// Only animated properties are asked for by name, and none are.
    fn GetNamedPropertyMapping(
        &self,
        _name: &PCWSTR,
        _index: *mut u32,
        _mapping: *mut GRAPHICS_EFFECT_PROPERTY_MAPPING,
    ) -> Result<()> {
        Err(Error::from(E_INVALIDARG))
    }

    fn GetPropertyCount(&self) -> Result<u32> {
        Ok(self.properties.len() as u32)
    }

    fn GetProperty(&self, index: u32) -> Result<IPropertyValue> {
        self.properties.get(index as usize).cloned().ok_or_else(|| Error::from(E_INVALIDARG))
    }

    fn GetSource(&self, index: u32) -> Result<IGraphicsEffectSource> {
        self.sources.get(index as usize).cloned().ok_or_else(|| Error::from(E_INVALIDARG))
    }

    fn GetSourceCount(&self) -> Result<u32> {
        Ok(self.sources.len() as u32)
    }
}

fn effect(
    id: GUID,
    properties: Vec<IPropertyValue>,
    sources: Vec<IGraphicsEffectSource>,
) -> IGraphicsEffect {
    Effect { name: RefCell::default(), id, properties, sources }.into()
}

/// The blurred picture behind a window, with more colour in it.
pub fn vivid_backdrop(compositor: &Compositor) -> Result<CompositionBrush> {
    let name = HSTRING::from("backdrop");
    let source = || -> Result<IGraphicsEffectSource> {
        CompositionEffectSourceParameter::Create(&name)?.cast()
    };
    let number = |value: f32| PropertyValue::CreateSingle(value)?.cast::<IPropertyValue>();

    let grey = effect(CLSID_D2D1Saturation, vec![number(0.0)?], vec![source()?]);
    // The result is k1*a*b + k2*a + k3*b + k4, clamped.
    let weights = PropertyValue::CreateSingleArray(&[0.0, 1.0 + VIVID, -VIVID, 0.0])?;
    let clamp = PropertyValue::CreateBoolean(true)?;
    let vivid = effect(
        CLSID_D2D1ArithmeticComposite,
        vec![weights.cast()?, clamp.cast()?],
        vec![source()?, grey.cast()?],
    );

    let brush = compositor.CreateEffectFactory(&vivid)?.CreateBrush()?;
    brush.SetSourceParameter(&name, &compositor.CreateHostBackdropBrush()?)?;
    brush.cast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn composition_accepts_the_effect() {
        // Its dispatcher queue belongs to the thread a renderer is made on.
        let _renderer = testing::renderer();
        vivid_backdrop(&Compositor::new().unwrap()).unwrap();
    }
}
