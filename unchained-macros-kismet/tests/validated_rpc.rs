//! Compile the generated native and outgoing signatures together.
#![feature(arbitrary_self_types_pointers)]
#![allow(non_snake_case)] // Match Unreal's registered name.

pub type BindingSelector = ();
struct Controller;
struct FString;

#[unchained_macros_kismet::kismet_runtime_bindings("/Script/Game.Controller")]
impl Controller {
    #[kismet_rpc(with_validation = true)]
    unsafe fn ServerCommand(self: *mut Self, line: *const FString) {}
}

#[test]
fn validated_rpc_has_separate_send_implementation_and_verdict() {
    let _: unsafe fn(*mut Controller, FString) -> Result<(), String> = Controller::ServerCommand;
    let _: unsafe fn(*mut Controller, *const FString) = Controller::ServerCommand_Implementation;
    let _: unsafe fn(*mut Controller, *const FString) -> bool = Controller::ServerCommand_Validate;
}
