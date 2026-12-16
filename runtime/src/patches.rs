//! Fixes to the game's own code, where it relies on something the runtime
//! does not give it. Each says what the original does and why it needs
//! changing.

use crate::kernel;

/// bdNetImpl (Demonware's networking, statically linked): the guest
/// address of the socket dispatcher, made once bdNet has an address and is
/// ready (its state, at +164, is 2). Null until then.
const BDNET_DISPATCHER: u32 = 80;

guest_hook! {
    /// `bdNetImpl::receiveAndDispatchAll` (bdNet-xbox.cpp), which the game
    /// calls every frame (from 0x82356998) on its bdNet object, whatever its
    /// state. If bdNet is not ready, the original only logs "not ready to
    /// work" and goes on to read packets through the null dispatcher. bdNet
    /// never becomes ready here, since the console is offline
    /// (XNetGetTitleXnAddr gives no address), so there is nothing to
    /// receive: skip the call until there is a dispatcher. Nothing reads the
    /// result.
    "826EDEB0" => fn bdnet_receive_and_dispatch_all(ctx, base) calls original_receive_and_dispatch_all {
        let bdnet = ctx.r3.u32();
        if kernel::get().memory.load_u32(bdnet + BDNET_DISPATCHER) == 0 {
            return;
        }
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_receive_and_dispatch_all(ctx, base) };
    }
}
