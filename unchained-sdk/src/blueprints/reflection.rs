//! Rust adapter from the native UObject model to Kismet reflection metadata.
//! The code in here tells the kismet macros how to locate a given class, object, or function.
//! These are mandatory for blueprint reflection resolvers.

use crate::Chivalry2::Engine::Runtime::CoreUObject::UObject::UObjectGlobals::StaticFindObject;
use crate::Chivalry2::Engine::{EFunctionFlags, UClass, UObject};
use crate::Chivalry2::Engine::{FProperty, UFunction};
use std::ptr;
use unchained_macros_kismet::schema::{FunctionSchema, PropertyKind, PropertyMetadata, PARM};
use unchained_macros_kismet::{FunctionMetadata, Reflection};
use widestring::U16CString;

pub(crate) struct EngineReflection;

unsafe fn class(owner: &str) -> Result<*const UClass, String> {
    let path = U16CString::from_str(owner).map_err(|_| "Reflected class path contains NUL")?;
    let object = unsafe { StaticFindObject(ptr::null_mut(), ptr::null_mut(), path.as_ptr(), false) };
    let object = unsafe { UObject::from_ptr(object) }.ok_or_else(|| format!("Class {owner} is not loaded"))?;
    if !unsafe { object.inherits_from("Class") } {
        return Err(format!("{owner} is not a UClass"));
    }
    Ok((object as *const UObject).cast())
}

unsafe fn find(owner: &str, member: &str) -> Result<*const UFunction, String> {
    unsafe { UClass::find_function(class(owner)?, member) }
        .ok_or_else(|| format!("Function {owner}::{member} was not found"))
}

unsafe fn metadata(function: *const UFunction) -> FunctionMetadata {
    FunctionMetadata {
        is_native: unsafe { (*function).function_flags.contains(EFunctionFlags::FUNC_Native) },
        // Read storage directly; a null pointer must not become an invalid Rust fn value.
        exec_thunk: unsafe { ptr::addr_of!((*function).func).cast::<usize>().read() },
        num_parms: unsafe { (*function).num_parms },
        return_value_offset: unsafe { (*function).return_value_offset },
    }
}

// SAFETY: Lookup validates class/function objects on the game thread.
unsafe impl Reflection for EngineReflection {
    unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String> {
        Ok(unsafe { metadata(find(owner, member)?) })
    }

    unsafe fn find_rpc(&self, owner: &str, member: &str, with_validation: bool) -> Result<FunctionMetadata, String> {
        let function = unsafe { find(owner, member)? };
        let flags = unsafe { &(*function).function_flags };
        let directions =
            EFunctionFlags::FUNC_NetServer | EFunctionFlags::FUNC_NetClient | EFunctionFlags::FUNC_NetMulticast;
        let native = flags.contains(EFunctionFlags::FUNC_Native);
        let is_static = flags.contains(EFunctionFlags::FUNC_Static);
        let networked = flags.contains(EFunctionFlags::FUNC_Net);
        let error = match (native, is_static, networked) {
            (false, _, _) => format!(
                "{owner}.{member} is not native. Remove its declaration from the #[kismet_runtime_bindings] impl. To call it, look up its UFunction and pass it and its parameter block to ProcessEvent; there is no native body to bind."
            ),
            (true, true, _) => format!(
                "{owner}.{member} is a static native method. Remove #[kismet_rpc] and make sure `{member}` has no self parameter."
            ),
            (true, false, false) => format!(
                "{owner}.{member} is a native instance method, not a network RPC. Remove the #[kismet_rpc] macro."
            ),
            _ if (flags.bits() & directions.bits()).count_ones() != 1 => format!(
                "{owner}.{member} is an unsupported kismet function. Cannot discover it properly via reflection. Use #[runtime_bindings] and #[bind_resolved_func] with a resolver to bind to it."
            ),
            _ if flags.contains(EFunctionFlags::FUNC_NetValidate) != with_validation => {
                let fix = if with_validation { "Remove `with_validation = true` from" } else { "Set `with_validation = true` on" };
                format!("RPC declaration disagrees with FUNC_NetValidate. {fix} the #[kismet_rpc] attribute on {owner}.{member}.")
            }
            _ => return Ok(unsafe { metadata(function) }),
        };
        Err(error)
    }

    unsafe fn default_object_slot(&self, owner: &str, slot: usize) -> Result<usize, String> {
        let object = unsafe { UClass::GetDefaultObject(class(owner)?, false) };
        if object.is_null() || slot % size_of::<usize>() != 0 {
            return Err(format!("Invalid default object or vtable slot for {owner}"));
        }
        let table = unsafe { object.cast::<*const usize>().read() };
        if table.is_null() {
            return Err(format!("Null vtable for {owner}"));
        }
        Ok(unsafe { table.add(slot / size_of::<usize>()).read() })
    }

    unsafe fn find_exec_schema(&self, owner: &str, member: &str) -> Result<(FunctionMetadata, FunctionSchema), String> {
        let function = unsafe { find(owner, member) }?;
        let info = unsafe { metadata(function) };
        let mut field = unsafe { (*function).ustruct.child_properties };
        let mut parameters = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while !field.is_null() {
            if !seen.insert(field as usize) || seen.len() > 4096 {
                return Err("Cyclic/excessive reflected parameter chain".into());
            }
            let property = unsafe { &*field.cast::<FProperty>() };
            if property.property_flags & PARM != 0 {
                let class = unsafe { (*field).class_private };
                if class.is_null() {
                    return Err("Reflected parameter has no field class".into());
                }
                let name = unsafe { (*class).name.to_string() };
                let kind = match name.as_str() {
                    "BoolProperty" => PropertyKind::Bool,
                    "ByteProperty" => PropertyKind::Byte,
                    "IntProperty" => PropertyKind::Int,
                    "FloatProperty" => PropertyKind::Float,
                    "ObjectProperty" => PropertyKind::Object,
                    "StrProperty" => PropertyKind::String,
                    "TextProperty" => PropertyKind::Text,
                    "StructProperty" => {
                        let strukt = unsafe {
                            field
                                .cast::<crate::Chivalry2::Engine::FStructProperty>()
                                .script_struct()
                        };
                        if strukt.is_null() {
                            return Err("Struct parameter has no script struct".into());
                        }
                        PropertyKind::Struct(unsafe { (*strukt).ufield.uobject.name() })
                    }
                    _ => PropertyKind::Unsupported(name),
                };
                parameters.push(PropertyMetadata {
                    identity: field as usize,
                    kind,
                    size: usize::try_from(property.element_size).map_err(|_| "Negative parameter size")?,
                    array_dim: property.array_dim,
                    flags: property.property_flags,
                    offset: usize::try_from(property.offset_internal).map_err(|_| "Negative parameter offset")?,
                });
            }
            field = unsafe { (*field).next };
        }
        Ok((
            info,
            FunctionSchema {
                function_identity: function as usize,
                parameters,
            },
        ))
    }
}
