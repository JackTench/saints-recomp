//! The symbols the recompiled code calls for its imports, `__imp__Name`: one
//! for every import, which runs its implementation if it has one and
//! otherwise reports the call and stops.

#![allow(non_snake_case)]

/// A stub for every import, which reports the call and stops.
#[allow(
    dead_code,
    reason = "an implemented import's stub is shadowed, so never used"
)]
mod stubs {
    use crate::context::PPCContext;

    macro_rules! define_stubs {
        ($($name:ident)*) => {$(
            pub fn $name(ctx: &mut PPCContext, _base: *mut u8) {
                crate::kernel::abi::unimplemented(stringify!($name), ctx)
            }
        )*};
    }
    with_imports!(define_stubs);
}

// Every name below resolves to the import's implementation, if it is named
// here, else to its stub: a name imported by name shadows the same name from
// a glob. An implementation left out of this list is never called, and the
// compiler warns that it is unused.
use stubs::*;

use super::achievement::XamUserCreateAchievementEnumerator;
use super::audio::{
    XAudioGetVoiceCategoryVolume, XAudioGetVoiceCategoryVolumeChangeMask,
    XAudioRegisterRenderDriverClient, XAudioSubmitRenderDriverFrame,
    XAudioUnregisterRenderDriverClient,
};
use super::cache::KeLockL2;
use super::config::{ExGetXConfigSetting, XGetGameRegion, XamGetSystemVersion};
use super::content::{
    XamContentCreateEnumerator, XamContentGetDeviceData, XamContentGetDeviceState,
    XamShowDeviceSelectorUI,
};
use super::dispatcher::{
    KeDelayExecutionThread, KeInitializeSemaphore, KeReleaseSemaphore, KeResetEvent, KeSetEvent,
    KeWaitForMultipleObjects, KeWaitForSingleObject, NtClearEvent, NtReleaseMutant,
    NtReleaseSemaphore, NtSetEvent, NtWaitForMultipleObjectsEx, NtWaitForSingleObjectEx,
};
use super::enumerator::XamEnumerate;
use super::file::{
    NtCreateFile, NtFlushBuffersFile, NtOpenFile, NtQueryDirectoryFile, NtQueryInformationFile,
    NtReadFile, NtSetInformationFile, NtWriteFile, ObCreateSymbolicLink, ObDeleteSymbolicLink,
};
use super::gpu::{
    VdCallGraphicsNotificationRoutines, VdEnableDisableClockGating,
    VdEnableRingBufferRPtrWriteBack, VdGetSystemCommandBuffer, VdInitializeEngines,
    VdInitializeRingBuffer, VdInitializeScalerCommandBuffer, VdIsHSIOTrainingSucceeded,
    VdPersistDisplay, VdRetrainEDRAM, VdRetrainEDRAMWorker, VdSetDisplayMode,
    VdSetGraphicsInterruptCallback, VdSetSystemCommandBufferGpuIdentifierAddress,
    VdShutdownEngines, VdSwap,
};
use super::handles::NtClose;
use super::input::{XamInputGetState, XamInputSetState};
use super::irql::{KeRaiseIrqlToDpcLevel, KfLowerIrql};
use super::modules::{RtlImageXexHeaderField, XexCheckExecutablePrivilege};
use super::net::{
    NetDll_WSACreateEvent, NetDll_WSAStartup, NetDll_WSAWaitForMultipleEvents,
    NetDll_XNetGetTitleXnAddr, NetDll_XNetQosServiceLookup, NetDll_XNetStartup, NetDll_socket,
};
use super::notify::{XNotifyGetNext, XNotifyPositionUI, XamNotifyCreateListener};
use super::objects::{
    NtCreateEvent, NtCreateMutant, NtCreateSemaphore, ObDereferenceObject,
    ObReferenceObjectByHandle,
};
use super::physical::{
    MmAllocatePhysicalMemoryEx, MmFreePhysicalMemory, MmGetPhysicalAddress, MmSetAddressProtect,
};
use super::profile::XamUserReadProfileSettings;
use super::rtl::{
    RtlEnterCriticalSection, RtlFillMemoryUlong, RtlInitializeCriticalSection,
    RtlInitializeCriticalSectionAndSpinCount, RtlLeaveCriticalSection, RtlTryEnterCriticalSection,
};
use super::spinlock::{
    KeAcquireSpinLockAtRaisedIrql, KeReleaseSpinLockFromRaisedIrql, KfAcquireSpinLock,
    KfReleaseSpinLock,
};
use super::statistics::MmQueryStatistics;
use super::status::RtlNtStatusToDosError;
use super::string::RtlInitAnsiString;
use super::threading::{
    ExCreateThread, ExTerminateThread, KeEnterCriticalRegion, KeGetCurrentProcessType,
    KeLeaveCriticalRegion, KeQueryBasePriorityThread, KeResumeThread, KeSetAffinityThread,
    KeSetBasePriorityThread, KeSetDisableBoostThread, KeTlsAlloc, KeTlsFree, KeTlsGetValue,
    KeTlsSetValue, KiApcNormalRoutineNop, NtResumeThread,
};
use super::time::{
    KeQueryPerformanceFrequency, KeQuerySystemTime, RtlTimeFieldsToTime, RtlTimeToTimeFields,
};
use super::title::{ExRegisterTitleTerminateNotification, XamLoaderGetLaunchDataSize};
use super::user::{XamUserGetName, XamUserGetSigninState, XamUserGetXUID};
use super::video::{
    VdGetCurrentDisplayGamma, VdGetCurrentDisplayInformation, VdQueryVideoFlags, VdQueryVideoMode,
    XGetVideoMode,
};
use super::vm::{NtAllocateVirtualMemory, NtFreeVirtualMemory, NtQueryVirtualMemory};
use super::xma::{XMACreateContext, XMAReleaseContext};
use super::xmsg::{XMsgInProcessCall, XMsgStartIORequest};

/// The exported symbols, each calling whatever its name resolves to above.
pub mod exports {
    use crate::context::PPCContext;

    macro_rules! define_exports {
        ($($name:ident)*) => {
            $(
                #[unsafe(export_name = concat!("__imp__", stringify!($name)))]
                // "C-unwind": ExTerminateThread unwinds out through the
                // recompiled code that called it.
                extern "C-unwind" fn $name(ctx: &mut PPCContext, base: *mut u8) {
                    super::$name(ctx, base)
                }
            )*

            /// Host address of every exported import function.
            pub fn addresses() -> Vec<usize> {
                vec![$($name as *const () as usize),*]
            }
        };
    }
    with_imports!(define_exports);
}
