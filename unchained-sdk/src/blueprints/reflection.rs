//! Rust adapter from the native UObject model to Kismet reflection metadata.
//! The code in here tells the kismet macros how to locate a given class, object, or function.
//! These are mandatory for blueprint reflection resolvers.

use crate::Chivalry2::Engine::Runtime::CoreUObject::UObject::UObjectGlobals::StaticFindObject;
use crate::Chivalry2::Engine::{EFunctionFlags, IAssetRegistry, UClass, UObject};
use crate::Chivalry2::Engine::{FProperty, UFunction};
use std::ptr;
use unchained_macros_kismet::schema::{FunctionSchema, PropertyKind, PropertyMetadata, PARM};
use unchained_macros_kismet::{FunctionMetadata, NetworkRole, Reflection};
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

unsafe fn default_object_vtable(owner: &str) -> Result<*const usize, String> {
    let object = unsafe { UClass::GetDefaultObject(class(owner)?, false) };
    if object.is_null() {
        return Err(format!("No default object for {owner}"));
    }
    unsafe { native_vtable(object, owner) }
}

unsafe fn native_vtable<T>(object: *const T, owner: &str) -> Result<*const usize, String> {
    let vtable = unsafe { object.cast::<*const usize>().read() };
    if vtable.is_null() {
        return Err(format!("Null vtable for {owner}"));
    }
    Ok(vtable)
}

unsafe fn asset_registry_slot(offset: usize) -> Result<usize, String> {
    // Serialize bounds the verified portion of the singleton's secondary table.
    if offset >= 0x1f8 || offset % size_of::<usize>() != 0 {
        return Err(format!("Invalid asset registry interface slot {offset:#x}"));
    }
    let interface = unsafe { IAssetRegistry::asset_registry_interface()? };
    Ok(unsafe { native_vtable(interface, "IAssetRegistry")?.byte_add(offset).read() })
}

unsafe fn metadata(function: *const UFunction) -> FunctionMetadata {
    let flags = unsafe { &(*function).function_flags };
    let directions =
        EFunctionFlags::FUNC_NetServer | EFunctionFlags::FUNC_NetClient | EFunctionFlags::FUNC_NetMulticast;
    FunctionMetadata {
        is_native: flags.contains(EFunctionFlags::FUNC_Native),
        is_static: flags.contains(EFunctionFlags::FUNC_Static),
        network: if !flags.contains(EFunctionFlags::FUNC_Net) {
            NetworkRole::Local
        } else if (flags.bits() & directions.bits()).count_ones() == 1 {
            NetworkRole::Rpc {
                with_validation: flags.contains(EFunctionFlags::FUNC_NetValidate),
            }
        } else {
            NetworkRole::InvalidDirection
        },
        exec_thunk: unsafe { (*function).func },
        num_parms: unsafe { (*function).num_parms },
        return_value_offset: unsafe { (*function).return_value_offset },
    }
}

// SAFETY: Lookup validates class/function objects on the game thread.
unsafe impl Reflection for EngineReflection {
    fn interface_reader(&self, owner: &str) -> Option<unchained_macros_kismet::InterfaceSlot> {
        match owner {
            "/Script/AssetRegistry.AssetRegistry" => Some(asset_registry_slot),
            _ => None,
        }
    }

    unsafe fn find_function(&self, owner: &str, member: &str) -> Result<FunctionMetadata, String> {
        Ok(unsafe { metadata(find(owner, member)?) })
    }

    unsafe fn rpc_sender_offsets(
        &self,
        image: &patternsleuth::image::Image<'_>,
        module_base: usize,
        members: &std::collections::BTreeMap<&'static str, &'static str>,
    ) -> Result<unchained_macros_kismet::rpc::RpcSenderOffsets, String> {
        let uobject_vtable = unsafe { default_object_vtable("/Script/CoreUObject.Object")? };
        // Disassembly uses preferred image addresses; vtable entries contain live pointers.
        let uobject_vtable_image_address = image_address(uobject_vtable as usize, module_base, image.base_address)?;
        let find_function_checked = UObject::__UNCHAINED_TARGET_FindFunctionChecked
            .binding()
            .entry_address()
            .ok_or("UObject::FindFunctionChecked is unbound")?;
        let find_function_checked_image_address =
            image_address(find_function_checked.get(), module_base, image.base_address)?;
        let process_event_runtime_address = UObject::__UNCHAINED_TARGET_ProcessEvent
            .binding()
            .entry_address()
            .ok_or("UObject::ProcessEvent is unbound")?
            .get();
        let mut rpc_names_by_packed_fname = std::collections::HashMap::new();
        for (&member, &owner) in members {
            let object = unsafe { &(*find(owner, member)?).ustruct.ufield.uobject };
            let name = object.uobject_base_utility.uobject_base.name_private;
            let packed_fname = u64::from(name.comparison_index.value) | (u64::from(name.number) << 32);
            rpc_names_by_packed_fname.insert(packed_fname, member);
        }
        super::rpc::find_rpc_sender_rvas(
            image,
            rpc_names_by_packed_fname,
            find_function_checked_image_address,
            uobject_vtable_image_address,
            process_event_runtime_address as u64,
        )
        .map_err(|e| e.to_string())
    }

    unsafe fn default_object_slot(&self, owner: &str, slot: usize) -> Result<usize, String> {
        if slot % size_of::<usize>() != 0 {
            return Err(format!("Unaligned vtable slot {slot:#x} for {owner}"));
        }
        Ok(unsafe { default_object_vtable(owner)?.byte_add(slot).read() })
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

fn image_address(live: usize, module_base: usize, image_base: u64) -> Result<u64, &'static str> {
    live.checked_sub(module_base)
        .and_then(|rva| image_base.checked_add(rva as u64))
        .ok_or("Invalid game module address")
}
