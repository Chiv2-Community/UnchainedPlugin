# Contributing to Unchained Plugin

## Contents

- [Your first change](#your-first-change)
- [Updating the SDK and macros](unchained-sdk/README.md)
- [Adding an instruction patch](#adding-an-instruction-patch)
- [Creating game hooks](#creating-game-hooks)
  - [Find the native owner and ABI](#find-the-native-owner-and-abi)
  - [Create a resolver](#create-a-resolver)
    - [Byte patterns](#byte-patterns)
    - [Platform selection](#platform-selection)
    - [Custom searches](#custom-searches)
  - [Declare a native binding](#declare-a-native-binding)
  - [Declare vtable methods](#declare-vtable-methods)
    - [Inherited vtables](#inherited-vtables)
  - [Create the detour](#create-the-detour)
  - [Validate hooks](#validate-hooks)
- [Creating commands](#creating-commands)
- [Creating vote types](#creating-vote-types)
- [Creating subscribers](#creating-subscribers)
- [State and game-thread work](#state-and-game-thread-work)
- [Logging](#logging)

## Your first change

1. Branch from `main` in a fresh checkout. Describe the behavior you want to
   change and how to reproduce it on the current build. Run Cargo from the
   workspace root so rustup selects the [pinned toolchain](rust-toolchain.toml).
2. Pick the smallest extension point. For example, to add a vote, follow
   [the `Speed` variant](#creating-vote-types) and test both passing and failing
   thresholds. Use a [subscriber](#creating-subscribers) to observe a game event
   or a [command](#creating-commands) for an explicit action. Check existing
   [SDK bindings](unchained-sdk/README.md) before adding a native hook.
3. Add a focused test for the changed behavior. For a launch option, update
   [`CLIArgs`](unchained-plugin/src/unchained/tools/cli_args.rs), its redaction
   policy, parser tests, the consumer and the [option reference](docs/launch-options.md).
   Run `cargo test --locked -p plugin-backend-integration-tests --test cli_args`
   to test argument handling without launching the game.
4. [Build the DLL](README.md#building-the-plugin) and run the
   [relevant checks](unchained-sdk/README.md#check-your-change). Inspect
   `git diff` after building: pre-build formatting can touch other files.
5. Open a focused pull request. Include the reproduction, expected and observed
   results, exact checks, features and storefronts tested. Call out anything
   untested. For native changes, include the evidence for the contract and how
   to undo the change. Omit game binaries, private source, credentials and caches.

### Workspace conventions

- Follow existing modules and feature gates.
- Declare dependency versions, Git sources, and local crate paths in the root
  `[workspace.dependencies]`. Members use `{ workspace = true }`, adding their
  own `features` or `optional = true` as needed.
- Cargo builds automatically format `unchained-log4rs`, `unchained-sdk`, and each `unchained-macros-*` crate in this checkout
  before compiling it. To format them all at once, run `cargo fmt-macros`. CI runs the same
  command with `--check`. These crates use standard rustfmt with a 120-column target.
  The [shared build script](build/README.md) reads `pre-build-steps` from each crate's `[package.metadata]`
  table. The SDK formats before generating native docs. The plugin selects `generate-native-binding-docs`
  for native documentation and `embed-build-metadata` for Git provenance and Windows version resources.
  Cargo compiles the crate after these steps, even if the list is empty or omitted.
  Rustfmt settings live in the root `rustfmt.toml`.
- Keep native declarations separate from plugin behavior.
- In plugin code, import SDK types directly from `unchained_sdk`; reserve `crate::` for plugin modules.
- Use the [build instructions](README.md#building-the-windows-dll-on-linux) for Linux cross-builds.

## Creating game hooks

Resolve a native address, declare its binding, then attach a plugin replacement.

- **Resolver and binding:** `unchained-sdk/src/Chivalry2/*`, beside the native owner.
- **Detour and instruction patches:** `unchained-plugin/src/unchained/runtime_modifications/*`, grouped by purpose.
- **Logging-only hooks:** `unchained-plugin/src/unchained/runtime_modifications/diagnostics.rs`.
- Use `runtime_bindings` and `bind_func_detour`; call the native binding for
  original-call bypass.

### Find the native owner and ABI

Establish the native contract before writing Rust declarations.

- Use source, debug symbols, and disassembly to verify arguments and returns.
- Follow the [source layout](docs/engine-sources.md):
  - Preserve native casing and header paths, including `Runtime`, `ThirdParty`,
    `CoreUObject`, and `TBL`.
  - Omit `Public`, `Private`, and `Classes`.
  - Put native game-plugin types under `unchained-sdk/src/Chivalry2/Plugins/`.
- Add new files to their parent `mod.rs`.
- Put resolvers before native types and bindings.
- Keep static methods static; declare instance receivers explicitly.
- Use C++ spelling for native bindings and virtual methods: `GetWorld`,
  `UDPEcho`, and `GetPost_GetMotd`, not snake_case.
- Add descriptive suffixes only to disambiguate overloads, such as
  `FindFileInPakFiles_Static` and `Serialize_WithTime`. Constructors use the
  type name; native C++ destructors use `Destructor`.
- Preserve destructor ABI details, including deleting flags and pointer returns.
- Preserve native acronyms: use `TBLFoo`, `GetTBLGameMode`, and `UTBLGameInstance`,
  never `TblFoo` or `GetTblGameMode`.
- Keep Rust-only helpers and trait implementations idiomatic Rust.
- Remove comments that only repeat signatures; retain ABI, ownership, safety,
  and source-evidence notes.
- Include hidden return-storage arguments.
- Use raw pointers unless Rust reference guarantees are established.
- Keep opaque types opaque; do not invent layouts.

### Create a resolver

Reuse an existing resolver or declare one beside the binding.

- Name project-defined method resolvers `Class__Method`; use `Function` for free
  functions and `Owner__Value` or `Value` for globals. Use `Class__Destructor`
  for destructors.
- Keep native spelling and capitalization, including `TBL` and `GetPost_*`.
- Upstream patternsleuth resolver types retain their upstream names.
- Resolver identifiers are cache/registration keys. When explicitly renaming one,
  update readiness checks, patches, tests and offset providers; old cached keys
  do not initialize the renamed binding.
- Resolve function entries, not interior instructions, for callable bindings.
- Wildcard relocations and build-dependent bytes with `??`.
- Verify each supported build; reject missing or conflicting addresses.
- Examples named `Example*` show syntax, not verified game signatures.
- Existing examples illustrate alternatives; do not register duplicate targets.

#### Byte patterns

Use `define_pattern_resolver!` when the patterns identify one unique address.
For call targets, cross-references, or ordered matches, use a BinaryBloodhound
matcher with `define_custom_resolver!` (see [Custom searches](#custom-searches)).

Existing UDP-ping resolver:

```rust
define_pattern_resolver!(FUDPPing__UDPEcho, [
    "48 89 5C 24 20 55 56 57 48 81 EC 90 00 00 00 49 8B D8 0F 29 B4 24 80 00 00 00 48 8B E9"
]);
```

#### Platform selection

Select patterns for each storefront build.

- Names: `STEAM`, `EGS`, `XBOX`, `OTHER`.
- [`unchained-sdk/src/platform.rs`](unchained-sdk/src/platform.rs) defines the SDK’s `BindingSelector` type (`PlatformType`).
  Pass `platform` to scan discovery, binding initialization, and hook attachment.
- `fallback = OTHER` advances only when a dictionary key is absent, not when a
  declared signature fails to match. The first declared entry wins.
- Each dictionary must explicitly include `STEAM` and `EGS`, as required by
  the enum's `#[resolver_selection_key(require = [STEAM, EGS], fallback = OTHER)]` configuration.
- Use `PLATFORM: None` to disable scanning, bindings, hooks, and patches for that
  storefront, even when `OTHER` has patterns. Empty lists are compile errors.
  Plain pattern lists apply to all storefronts.

```rust
define_pattern_resolver!(ExampleFunction, {
    PlatformType::STEAM: ["48 89 5C 24 ?? 57"],
    PlatformType::EGS: ["40 53 48 83 EC ??"],
    PlatformType::OTHER: ["48 8B C4 48 89 58 ??"]
});

define_pattern_resolver!(ExampleSteamOnly, {
    PlatformType::STEAM: ["48 89 5C 24 ?? 57"],
    PlatformType::EGS: None,
    PlatformType::XBOX: None,
    PlatformType::OTHER: None,
});
```

#### Custom searches

Use BinaryBloodhound to compose searches and recover function entries.

- `define_custom_resolver!` requires a no-input matcher yielding exactly one
  `u64` address.
- Use `.root_functions()` for interior matches, `.addresses()` for address
  values, and `.ensure_one()` to reject missing or conflicting results.
- Use `using crate::PlatformType, |platform| { ... }` for
  matcher construction from the platform passed to the scan.
  This selects the search; it does not register a platform restriction.
- For custom resolvers, see the
  [resolver reference](unchained-macros-patternsleuth/resolvers.md#macros).
- See [custom resolver examples](unchained-macros-patternsleuth/resolvers.md#custom-resolvers)
  for error handling and platform-aware searches.

```rust
use binary_bloodhound::BinaryMatcher;

define_custom_resolver!(ExampleRootFunction, {
    BinaryMatcher::patterns(["48 89 5C 24 ?? 57"])?
        .root_functions()
        .addresses()
        .ensure_one()
});
```

### Declare a native binding

Declare an empty `unsafe fn` inside `#[runtime_bindings] impl Type`.

- Pass the resolver's type path to `bind_resolved_func`; do not rename its import.
- `self::ResolverName` explicitly selects the current module's resolver.
  Qualification is optional when unambiguous; `Self::` instead refers to the type.
- Use `pub` for SDK methods referenced by plugin callbacks. `pub(crate)` limits
  the method and generated callback metadata to the SDK crate.
- For instance methods, declare `self: *mut Self` or another verified receiver.
- The generated ABI is Windows x64 `extern "C"`.
- Macros do not infer C++ layouts or verify signatures against the binary.
- Startup initializes bindings automatically; uninitialized calls panic.

Static UDP-ping binding, with an opaque callback type:

```rust
use crate::Chivalry2::Engine::FString;
use std::ffi::c_void;

pub type FIcmpEchoResultCallback = c_void;

pub struct FUDPPing {
    _private: (),
}

#[unchained_macros_core::runtime_bindings]
impl FUDPPing {
    #[unchained_macros_core::bind_resolved_func(FUDPPing__UDPEcho)]
    pub unsafe fn UDPEcho(
        endpoint: *const FString,
        timeout: f32,
        #[native_by_value] callback: *mut FIcmpEchoResultCallback,
    ) {}
}
```

Other binding sources:

- **Patternsleuth:** pass a typed resolver declaration. Adapt upstream resolvers
  with `define_custom_resolver!(Name, delegate upstream::Resolver)` first.
- **Provider offsets:** declare `define_offset_resolver!(GetPost_GetMotd)`, then
  use `bind_resolved_func(GetPost_GetMotd)` inside `runtime_bindings`.
  Populate that exact key in `OffsetProvider` with
  an RVA, not an absolute address. See the
  [OpenAPI bindings](unchained-sdk/src/Chivalry2/Plugins/OnlineSubsystemPlayFab/OpenAPIMerged/OpenAPIClientApi.rs).
- **Native globals:** mirror every C++ static/global used here as a Rust static,
  with native spelling and declaring-header placement. Use
  `bind_resolved_value(Resolver, Address)` for inline storage, or `Value` for a
  pointer slot. Read explicitly at call sites:
  `unsafe { GMalloc.read().Malloc(size, alignment) }`.
  rust-ctables handles vtable dispatch; no global forwarders are generated.
  No owning handles, slot borrows,
  cached pointees, or binding locks. Native synchronization still applies.
  These are not detour targets; plugin-owned state is separate. See
  [native statics](unchained-macros-core/README.md#native-globals).

### Declare vtable methods

Use `rust_ctables::cpp_struct` for calls dispatched through a native object's vtable.

- Keep vtable declarations with their native owner under `unchained-sdk/src/Chivalry2/*`.
- Verify the vptr location, slot offsets, receiver, and ABI for supported builds.
- `offset(...)` is a **byte offset within the vtable**, not a slot index or RVA.
  Slots are eight bytes on Windows x64; declarations advance one slot each.
- Use explicit offsets to skip unmodeled entries.
- Generated methods are unsafe and use the object's current vtable.
- Keep the object and table alive; obey native aliasing and thread requirements.
- Vtable dispatch needs no pattern resolver, but it does not initialize or
  validate the object.

Existing `FUniqueNetId` entries at `0x28` and `0x30`:

```rust
use crate::Chivalry2::Engine::FString;

#[rust_ctables::cpp_struct]
pub struct FUniqueNetId {
    #[vtable(
        offset(0x28);
        IsValid(&self) -> bool;
        ToString(&self, output: *mut FString) -> *mut FString;
    )]
    vtable: *const (),
}

unsafe fn read_id(id: &FUniqueNetId) -> Option<String> {
    if !unsafe { id.IsValid() } {
        return None;
    }
    let mut output = FString::new();
    unsafe { id.ToString(&mut output) };
    Some(output.to_string())
}
```

- `ToString` explicitly models caller-provided return storage.
- `&self` supplies the native `this` pointer.
- Use `self: *mut Self` for raw mutable receivers when a Rust borrow is
  inappropriate; see [FOutputDevice](unchained-sdk/src/Chivalry2/Engine/Runtime/Core/Misc/OutputDevice.rs).
- See [FUniqueNetId](unchained-sdk/src/Chivalry2/Engine/Runtime/CoreUObject/UObject/CoreOnline.rs)
  for a native-table fixture test and
  [FInternetAddr](unchained-sdk/src/Chivalry2/Engine/Runtime/Sockets/IPAddress.rs) for a slot-15 call.

#### Inherited vtables

Extend the inherited primary vtable rather than adding a second vptr.

- Put `#[inherit]` and `#[vtable(...)]` on the embedded base field.
- Offsets remain relative to the vtable start.
- Model base layout and subobject placement accurately; do not guess adjustments
  for multiple inheritance.
- The generated methods forward through the inherited vptr.

Existing `UObject::GetWorld` binding at byte offset `0x150`:

```rust
use crate::Chivalry2::Engine::{UObjectBaseUtility, UWorld};

#[rust_ctables::cpp_struct]
pub struct UObject {
    #[inherit]
    #[vtable(
        offset(0x150);
        GetWorld(&self) -> *mut UWorld;
    )]
    pub uobject_base_utility: UObjectBaseUtility,
}
```

### Create the detour

Target the binding method from a functional module under `unchained-plugin/src/unchained/runtime_modifications/`.

- Place detours after statics and before public structs. See
  [declaration order](docs/engine-sources.md#declaration-order).
- Use an unsafe free function; declare instance receivers as the first argument.
- Use snake_case for detour function and parameter names, even when the native
  binding uses C++ spelling.
- The macro checks argument types, return types, and lifetime relationships
  against the binding at compile time.
- Calling the binding invokes the original, bypassing this replacement.
- Assume startup initialized required bindings.
- A generated vtable method is not a `bind_func_detour` target. To intercept a
  concrete virtual implementation, resolve its entry and declare a separate
  `runtime_bindings` method. Calling through the vtable may re-enter the hook;
  use the resolver-backed binding for original calls.
- Choose one callback per native binding: replacement, entry listener or exit
  listener. Kismet `#[dummy]` declarations support entry only. Mutually exclusive
  runtime conditions do not allow two selected callbacks.
- Only one detour may own a native address. For handwritten registration, pass the
  verified target and typed replacement to `DetourRegistration::new`; see the
  [core example](unchained-macros-core/README.md#handwritten-registrations).
- The condition defaults to `|| true`. A false condition skips hook creation.
- Preserve native thread, ownership, pointer, and callback-lifetime rules.
- Do not let Rust panics unwind through native callers.
- Match binding/replacement feature gates; gate whole modules when appropriate.
- Keep `register_patch` instruction patches here too; keep resolvers in the native model.
- See [binding and trampoline contracts](docs/native-bindings.md).

Alternative replacement for the existing UDP hook:

```rust
use unchained_sdk::Chivalry2::Engine::{FString, FUDPPing, FIcmpEchoResultCallback};
use crate::unchained::tools::hook_globals::cli_args;

#[unchained_macros_core::bind_func_detour(FUDPPing::UDPEcho, || !cli_args().is_server())]
unsafe fn log_udp_echo(
    endpoint: *const FString,
    timeout: f32,
    callback: *mut FIcmpEchoResultCallback,
) {
    sdebug!("UDP ping requested with timeout {}", timeout);
    unsafe { FUDPPing::UDPEcho(endpoint, timeout, callback) };
}
```

### Validate hooks

Test replacement behavior and check native contracts separately.

- Add behavioral tests for the replacement.
- Run `cargo test --locked --lib` on Windows with affected features enabled
  and disabled. Linux needs cargo-xwin and a Windows test runner such as Wine.
- Verify addresses, ABI, and behavior in supported game builds; unit tests
  cannot prove native ABI correctness.
- [Force a fresh scan](unchained-sdk/README.md#verify-a-resolver-change) when changing a resolver.

## Adding an instruction patch

Use a detour when you need the original call, typed arguments or a result.
For a fixed change to an existing instruction, trace the current desync fix:
[`--desync-patch`](docs/launch-options.md#launch-mode-profiles-and-mods)
sets `apply_desync_patch`. The [net mode patch](unchained-plugin/src/unchained/runtime_modifications/hosting/desync/net_mode.rs)
uses it to conditionally apply `FORCE_SERVER_NET_MODE` at the
[SDK resolver](unchained-sdk/src/Chivalry2/Engine/Runtime/Engine/Engine/NetDriver.rs).
That patch is already registered.

1. Verify the target, original instructions, instruction boundaries and intended
   change on each supported build. Record the byte **offset from the resolved
   address**. Stop if a build has an ambiguous target or different instructions.
2. Reuse or [declare a resolver](#create-a-resolver) in the SDK. In the plugin,
   add your module under `runtime_modifications` and declare it in the parent
   `mod.rs`. Import the resolver type and `unchained_macros_core::{register_patch, Patch}`.
3. Put `#[register_patch(Resolver, || enabled())]` on a uniquely named,
   immutable `static` of type `Patch`. Choose the constructor and, if needed,
   a storefront selector using the [complete synthetic examples](unchained-macros-patternsleuth/patches.md).
   A false condition skips application; it does not remove the scan requirement.
4. An unqualified patch requires an unrestricted resolver. For storefront-specific
   registrations, cover every required storefront enabled by the resolver across
   the whole set. Check for overlapping writes. Registration checks cannot verify
   the original bytes or roll back earlier writes after a later failure.
5. Test selection and writes with a fake writer, as in
   [`selected_patches.rs`](unchained-macros-patternsleuth/tests/selected_patches.rs).
   Exercise the enabled, disabled and missing-target paths. Check a fresh scan
   and launch with and without the change. To revert, exit the game, restore
   the previous DLL and matching cache or rescan, then restart.

## Creating commands

Declare arguments with `#[game_command]`, implement `Command<Args>`, and register the handler.
The macro supplies the same declaration to the handler and the native role index.

- Add the implementation under `unchained-plugin/src/unchained/modules/`; declare it in `unchained-plugin/src/unchained/modules/mod.rs`.
- Derive `clap::Parser` for arguments; it also supplies `CommandFactory`.
- Declare sources on the argument struct with `input(chat, discord)`, for example. Use `input(any)` alone for all sources.
  `console` accepts client and host consoles; `server_console` accepts only the host console.
- Use `discord_role = "admin"` for a local command like `listmodmaps` that requires a role only on Discord.
- Set `role = "referee"` to require a named role. A role implies RPC. The host console can execute directly
  when allowed by `input`.
- For client console commands, `rpc = true` sends the original line through `ServerAdminCmd`.
  At engine startup the plugin indexes the seven native command lists and then applies command
  declarations. The client and server entries for a name are independent. An RPC override inherits
  the server entry’s role unless it declares another. Give new remote commands a role: without a
  native server entry there is no role to inherit. The game’s validator checks the invoking player
  against the resulting role. RPC transport requires `server_registration`.
- Chat commands already arrive through the game's chat RPC. The host checks the sender before
  dispatching; clients receiving a chat message do not forward it. Discord uses its configured
  role mapping and cannot inherit a native player's authorization.
- Register server commands in `unchained-plugin/src/unchained/features/events.rs::initialize_subscribers`.
- Register shared client and host diagnostics in `initialize_console_commands`.
- A local player in an authoritative world (standalone or listen host) sees their own chat as `dev`.
  The host starts with `dev`, which inherits `superadmin` → `admin` → `limitedadmin` by default.
  Server-only handlers still require server startup.
- Register Discord-dependent commands during Discord initialization in
  `unchained-plugin/src/unchained/features/discord.rs`.

```rust
use async_trait::async_trait;
use clap::Parser;
use crate::unchained::commands::Command;
use crate::unchained::events::models::CommandRequest;

#[unchained_plugin_proc_macros::game_command(
    input(server_console), role = "admin", name = "example-log", about = "Write a diagnostic message"
)]
#[derive(Parser, Clone)]
pub struct ExampleLogArgs {
    pub message: String,
}

pub struct ExampleLogCommand;

#[async_trait]
impl Command<ExampleLogArgs> for ExampleLogCommand {
    async fn execute(&self, args: ExampleLogArgs, _request: &CommandRequest) -> Result<(), String> {
        sinfo!("{}", args.message);
        Ok(())
    }
}
```

Registration inside `initialize_subscribers`:

```rust
commands.register(ExampleLogCommand);
```

Invalid arguments, disallowed inputs and missing grants produce `CommandRejectedEvent`.
Override `async fn on_unauthorized(&self, request: &CommandRequest) -> Option<String>` to customize
the reply for disallowed inputs or missing grants. `request.actor` identifies the sender.
Return `Some(message)` to reply in the originating Discord channel, to the player privately, or
on the console. Return `None` to stay silent. The command remains rejected either way.

Return `Err` for an operation that failed after dispatch. Its message appears in `CommandFailedEvent`
and may be shown in chat, so omit secrets. `Ok(())` produces `CommandExecutedEvent`.

## Creating vote types

Add a variant to [`Vote`](unchained-plugin/src/unchained/modules/votes.rs). Its fields define
the arguments and its doc comment appears in `!vote help`. See `Speed` for an example.

- Set minimum turnout and the required yes fraction in `thresholds`.
- Describe the proposed change in `description`. Use the parsed values in `execute`.
- [Voting](unchained-plugin/src/unchained/modules/vote.rs) retains the proposal until the poll
  closes and runs it only if both thresholds are met.

## Creating subscribers

Implement `Subscriber<T>` to consume events or periodic ticks.

When commands read live state, register them on the same subscriber. For example,
[`StatsTrackerSubscriber`](unchained-plugin/src/unchained/modules/stats.rs) tracks kills for
`!top`, `!mystats` and streak announcements. Match ends, map changes and server restarts save
changed totals to `stats.json`. Streaks and match counts stay in memory.

- Add a module under `unchained-plugin/src/unchained/modules/` and declare it in `mod.rs`.
- Use `GameEvent` for gameplay events or
  `crate::unchained::events::broadcast::BroadcastMessage` for outgoing messages.
- Implement `on_event` for events or `on_tick` for periodic work. Only the gameplay bus ticks.
- Subscribe to the matching bus in `unchained-plugin/src/unchained/features/events.rs::initialize_subscribers`.
- `subscribe` logs duplicate subscriber types on the same bus and returns `false`. Start dependent work only after successful registration.
- Keep handlers brief; slow work delays other subscribers.

```rust
use async_trait::async_trait;
use crate::unchained::events::bus::Subscriber;
use crate::unchained::events::models::GameEvent;

pub struct MapLogSubscriber;

#[async_trait]
impl Subscriber<GameEvent> for MapLogSubscriber {
    async fn on_event(&mut self, event: &GameEvent) {
        if let GameEvent::MapChangeEvent(url) = event {
            sinfo!("Map changed to {url}");
        }
    }
}
```

Registration inside `initialize_subscribers`:

```rust
game.subscribe(MapLogSubscriber).await;
```

## State and game-thread work

Keep native access on the correct thread and shared state explicit.

- Inject publishers and shared state through constructors; see
  [stats commands and subscribers](unchained-plugin/src/unchained/modules/stats.rs).
- Reuse existing hook state; add globals only when callback access requires them.
- Queue native work with
  `unchained::runtime_modifications::unchained_integration::game_thread::run_on_game_thread`.
- Capture owned data; look up native objects inside the queued job.
- Do not hold locks while waiting for game-thread work.
- Use `queue_native_command` to run native console commands on the game thread.

## Logging

Use the shared logging macros rather than `println!`.

- Use specific messages; omit secrets such as passwords and tokens.
- See [emitting diagnostics](docs/logging.md#contributor-guide-emitting-diagnostics)
  for macros and function metadata.
- See [target levels](docs/logging.md#set-log-levels) and
  [structured logging](docs/logging.md#structured-logging) for configuration.
- See [log locations](docs/logging.md#log-location) and
  [chat logging](docs/logging.md#chat-logging) for output files and chat encoders.

```rust
sdebug!("Loading save game from slot {} (user index {})", slot, index);
```
