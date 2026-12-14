# unchained-macros-kismet

Kismet native-body bindings layered on `unchained-macros-core`.

Each reflected method becomes a core `bind_resolved_func` binding, which supplies
its native-source documentation, including for private methods. Reflection lookup
details supplement the C++ implementation and existing safety notes; they do not replace them.
The plugin implements layout-specific UObject access. This crate owns the attribute,
native-function validation, parameter handling, thunk decoding, and address caching.

```rust,ignore
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Engine.GameplayStatics")]
impl UGameplayStatics {
    pub unsafe fn GetAllActorsOfClass(
        context: *const UObject,
        actor_class: *mut UClass,
        output: *mut TArray<*mut UObject>,
    ) {}
}
```

- Every method must be an empty unsafe native declaration. Static/instance ABIs,
  lifetimes, hidden return storage, and ownership remain the author's responsibility.
- The attribute generates typed resolver values named `Owner__Method` for discovery,
  not per-method resolver types. Callable wrappers and signature metadata use
  `unchained-macros-core::runtime_bindings`.
- Existing `bind_func_detour(Type::Method)` attributes work unchanged. A binding
  without a detour is initialized too; no passive detour is needed for direct calls.

## Usage setup

Generated Kismet targets use the declaring crate’s `BindingSelector` type alias.
Pass the same selector value to `KismetReflectionResolver<S>` and `KismetExecResolver<S>` initialization.

For Chivalry 2, use [`unchained_sdk::initialize` and its post-engine callback](../unchained-sdk/src/bootstrap.rs).
For another game, pass these two arguments to `KismetContext::new`:

- **`Reflection`:** Implement `find_function(owner, member)` to look up a `UFunction` and return
  its native and static flags, network role (including validation), exec address, parameter count, and return offset. For `#[dummy]` listeners,
  also implement `find_exec_schema` to return that metadata and the parameter layout from the
  same `UFunction`. Virtual bindings also need `default_object_slot`. See the SDK’s [reflection adapter](../unchained-sdk/src/blueprints/reflection.rs).
- **`ExecEnvironment`:** Supply the module base, the offset of `FFrame::Code`, and the original
  entry addresses of `FFrame::Step` and `FFrame::StepExplicitProperty`. Ordinary native bindings
  use those addresses to decode the exec thunk; they do not require either Step detour.

For dummy listeners, supply a game-thread adapter with `with_dummy_dispatch`.
The [SDK adapter](../unchained-sdk/src/blueprints/dummy_exec.rs) steps only
intercepted dummy invocations. Neither Step method is detoured.

Each declaration also generates `execFoo(context, frame, result)`, a raw VM
binding to `Foo`'s reflected exec pointer. Its frame must already describe that
invocation. It is not the native C++ calling convention.

On the game thread, once reflection is ready and callers are quiescent, construct the context.
Call `context.initialize_reflected_bindings(selector)` for native methods and
`initialize_bindings_for::<KismetExecResolver<S>>` for dummy wrappers. Attach each backend’s
hooks after its bindings and aliases are published. See the plugin’s
[startup sequence](../unchained-plugin/src/unchained/runtime_modifications/unchained_integration/runtime_bindings.rs).

## Decoder limits

Before decoding, generated native bindings check native status, the exec pointer,
static versus instance dispatch, argument count and presence of a return value.
A writable first argument pointing to the returned type can represent hidden
return storage. RPCs require a void instance method and also check network
direction and the validation flag. A return
parameter is excluded from the argument count. The reflection adapter cannot
override the decoded native address.

`ExecEnvironment::decode_direct_call_target(thunk, parameters)` is Windows x64 only.
It uses unwind metadata to bound the thunk and checks executable mappings.
`ExecThunkParameters::Stepped` discovers the first direct call after the last
recognized frame-step call. For functions with no non-return parameters,
`NoArguments { frame_code_offset }` requires the supported inline
`Code += (Code != nullptr)` sequence before selecting the first direct call.
Hidden native return storage is not a reflected argument.
This is candidate discovery, not ABI verification: independently inspect each
declaration's thunk and native target before use.

For void instance methods without parameters, Kismet also recognizes a leaf
wrapper without unwind metadata: exactly the 26-byte Windows x64 frame
advance using RAX/R8 followed by `jmp rel32`. The destination must have its
own unwind entry in the game module.

Unsupported indirect calls, other external/tail branches, invalid instructions, missing unwind
entries, and unsupported parameter handling fail closed. No-argument thunks
also reject helpers or branches before Code advancement, frame-register replacement,
branches before the native call, and contradictory frame-step calls.
Inlined bodies and shipping-folded leaf stubs are unsupported.
There is **no fallback to the exec thunk**, whose ABI is different.

Ordinary methods with `self` need no dispatch annotation. If the first call
after argument handling is indirect, it must be the only call through the
entry object's primary vtable, at that exact instruction. Kismet reads the
concrete slot from the class default object. Static declarations require a
direct call. Interface subobjects are unsupported.

The post-engine pass batches virtual and RPC discovery, scanning each distinct
receiver thunk once. A standalone instance method named `Name_Implementation`
binds the receiver of reflected `Name` without generating a sender.

### Native singleton interfaces

For a reflected interface with one concrete implementation, the host can
provide `Reflection::interface_reader` for its exact owner path. Bind the
interface method with `self` and pass the native interface pointer. The reader
must bounds-check the discovered byte offset against the interface table.
The enclosing UObject's vtable is not a substitute.

Each path must step all arguments and reach the same first indirect call on
the entry receiver. Only forward branches are supported before dispatch.
Cleanup can loop within the suffix. Discovery rejects wrappers over 4096 bytes
or more than 4096 instruction visits before dispatch. The resolved target is
shared across calls, so this does not support multiple implementations.

### RPC declarations

Declare a native instance RPC once, using its registered name:

```rust,ignore
#[kismet_runtime_bindings("/Script/TBL.TBLPlayerController")]
impl ATBLPlayerController {
    #[rpc]
    pub unsafe fn ServerSetPlatformOSSUniqueId(self: *mut Self, id: *const FUniqueNetIdRepl) {}
}
```

This generates `execServerSetPlatformOSSUniqueId` (VM ABI) and
`ServerSetPlatformOSSUniqueId_Implementation` (detourable native ABI).
The root name binds the native sender that calls `ProcessEvent`. Kismet uses the registered name
cache and the Windows x64 UHT dispatch sequence to find its native entry during post-engine
initialization. Missing or ambiguous senders fail discovery. Calling `_Implementation` directly executes the body locally.
Binding checks native instance/network flags, void
return and argument count. The unsafe declaration supplies the native argument
types; the generated native methods reuse them verbatim.

`#[bind_resolved_func(...)]` overrides discovery per method. Put it on the
`#[rpc]` declaration for the sender, or declare `execName`, `Name_Implementation`
or `Name_Validate` in the same impl with the root’s `cfg` guards. Order does
not matter. Explicit methods use their own resolver and platform selection.
Only generated bindings require reflection and post-init validation.

Use `#[rpc(with_validation = true)]` for an Unreal `WithValidation` RPC.
This also generates `Name_Validate` with the native implementation’s arguments
and a `bool` return. The default is `false`; the setting must match the reflected
`FUNC_NetValidate` flag in either direction. Discovery requires exactly two matching callsites with distinct
slots. It uses the supported Unreal wrapper layout: the validator callsite appears
first in address order, followed by the implementation. It does not decode the verdict test.
The resolver binds each vtable entry as stored, including leaf functions and jump stubs.
Entries must point into executable memory in the game module; they need no unwind record.

For manually constructed resolvers, use `rpc_validator(owner, member, arity)` for
`_Validate` and `discover_virtual(owner, member).with_rpc(arity, true)` for
`_Implementation`. Both check the reflected RPC's void return and argument count.

## Dummy entry listeners

Verified native bodies use core’s `NativeTarget` with replacement, entry, and
exit capabilities. `#[dummy]` generates a Kismet-owned `DummyExecTarget` with
only `SupportsEntry`; exit and detour attributes fail to type-check.

```rust
# pub type BindingSelector = ();
# fn main() {}
use unchained_macros_kismet::kismet_runtime_bindings;
use unchained_macros_core::bind_func_entry_listener;
struct Library;
struct FString; // Use the actual native layout in the plugin.
#[kismet_runtime_bindings("/Script/Fixture.Library")]
impl Library {
    pub unsafe fn NativePredicate(value: i32) -> bool {}

    #[dummy]
    pub unsafe fn PrintWarning(message: &FString) {}
}
#[bind_func_entry_listener(Library::PrintWarning)]
unsafe fn warning(message: &FString) {}
```

- `#[dummy]` takes no parameters. Verification is an unsafe declaration contract,
  not automatic disassembly proof. Verify the current binary's argument order,
  exact top-level Step count, and live independent slots through the final Step.
  The wrapper must remain unique,
  including UFunctions loaded later. Verify this when declaring the wrapper;
  reflection checks its layout, not address uniqueness.
- Native and dummy methods can share one `#[kismet_runtime_bindings]` impl.
- `#[dummy]` identifies verified no-op **or cleanup-only**
  native bodies. Decoder failure is never dummy evidence.
- The SDK adapter consumes verified void wrappers on the game thread. It steps
  each input once, finishes the frame, invokes the listener, and releases its
  temporary owners. Foreign-thread calls and rejected frames forward untouched.
- Zero-argument listeners run before the original; result-producing wrappers
  with inputs are not supported for consuming observation. Result storage is
  never borrowed. Arrays and mutable ref/out parameters are unsupported.
- Core isolates listener panics. Callback borrows cannot outlive the invocation.
- Coverage is calls through the unique exec wrapper, not direct native calls.
  Exec-only markers are not callable native methods and cannot themselves be
  detoured. Ordinary native bindings retain entry/exit listeners and detours.

Dummy methods cannot have exit listeners, even with Copy inputs and a void result:

```compile_fail
# pub type BindingSelector = ();
# fn main() {}
struct Library;
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Fixture.Library")]
impl Library {
    #[dummy]
    pub unsafe fn RemovedBody(value: i32) {}
}
#[unchained_macros_core::bind_func_exit_listener(Library::RemovedBody)]
unsafe fn returned(result: &()) {}
```

Non-void dummy declarations also reject exit listeners:

```compile_fail
# pub type BindingSelector = ();
# fn main() {}
struct Library;
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Fixture.Library")]
impl Library {
    #[dummy]
    pub unsafe fn RemovedPredicate() -> bool {}
}
#[unchained_macros_core::bind_func_exit_listener(Library::RemovedPredicate)]
unsafe fn returned(result: &bool) {}
```

Dummy methods cannot be detoured:

```compile_fail
# pub type BindingSelector = ();
# fn main() {}
struct Library;
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Fixture.Library")]
impl Library {
    #[dummy]
    pub unsafe fn RemovedBody() {}
}
#[unchained_macros_core::bind_func_detour(Library::RemovedBody)]
unsafe fn replacement() {}
```

Dummy markers cannot be called directly:

```compile_fail
# pub type BindingSelector = ();
# fn main() {}
struct Library;
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Fixture.Library")]
impl Library {
    #[dummy]
    pub unsafe fn RemovedBody() {}
}
fn unreachable_call() { unsafe { Library::RemovedBody(); } }
```

The context owns its adapter, which need not implement Send or Sync. The context
itself remains game-thread-only:

```compile_fail
fn require_send<T: Send>() {}
require_send::<unchained_macros_kismet::KismetContext>();
```

```compile_fail
fn require_sync<T: Sync>() {}
require_sync::<unchained_macros_kismet::KismetContext>();
```

Unsafe declarations are required:

```compile_fail
# pub type BindingSelector = ();
# fn main() {}
struct Native;
#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Fixture.Native")]
impl Native {
    fn Call() {}
}
```

See [reflection binding usage and limits](../docs/kismet-runtime-bindings.md).
