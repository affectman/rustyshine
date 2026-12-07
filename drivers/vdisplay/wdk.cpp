// Keep WDF/IddCx inline DDIs and WDK-owned layouts on the C side of the ABI.
#include <ntstatus.h>
#define WIN32_NO_STATUS
#include <windows.h>
#include <evntprov.h>
#include <strsafe.h>
#include <wdf.h>
#include <IddCx.h>

typedef struct {
    UINT width, height, refresh_numerator, refresh_denominator, total_width, total_height;
} MonitorMode;

// A monitor description owned by Rust. `owner` goes back to rs_free_description once.
typedef struct {
    const BYTE *edid;
    UINT edid_size;
    const MonitorMode *modes;
    UINT mode_count;
    UINT hdr;
    void *owner;
} DescriptionView;

extern "C" NTSTATUS rs_monitor_arrive(IDDCX_ADAPTER adapter, UINT profile);
extern "C" UINT rs_describe_modes(const BYTE *data, UINT size, MonitorMode *output, UINT capacity,
    UINT *count, UINT *hdr);
extern "C" void rs_free_description(void *owner);
extern "C" void *rs_start_frames(IDDCX_SWAPCHAIN swapchain, HANDLE available, LUID render_adapter,
    void *hdr_state, ULONG use_buffer2);
extern "C" void rs_stop_frames(void *worker);
extern "C" void *rs_create_sessions();
extern "C" void rs_destroy_sessions(void *sessions);
extern "C" void rs_sessions_bind(void *sessions, UINT_PTR adapter, UINT profile, UINT features, UINT64 generation);
extern "C" void rs_sessions_set_power(void *sessions, LONG powered);
extern "C" void rs_sessions_tick(void *sessions);
extern "C" void rs_sessions_file_closed(void *sessions, UINT_PTR file);
extern "C" void rs_sessions_monitor_gone(void *sessions, UINT64 lease);
extern "C" void rs_sessions_forget_adapter(void *sessions, UINT64 generation);
extern "C" NTSTATUS rs_sessions_control(void *sessions, UINT_PTR file, ULONG code,
    const BYTE *data, size_t input_size, BYTE *output, size_t output_size, size_t *written);

static const GUID session_interface = {0xc1fd9fa0, 0x3c27, 0x4ca2, {0xbe, 0x83, 0x14, 0xad, 0x0b, 0x09, 0xe8, 0xb8}};
static const DEVPROPKEY hdr_property = {{0x2825bb0e, 0x41db, 0x49b4, {0xa2, 0x4d, 0x1e, 0x12, 0x7f, 0xeb, 0x62, 0x3e}}, 2};
static constexpr ULONG acquire_monitor = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x900, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG renew_monitor = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x901, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG release_monitor = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x902, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG query_driver = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x903, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static_assert(acquire_monitor == 0x22e400 && renew_monitor == 0x22e404 && release_monitor == 0x22e408 &&
    query_driver == 0x22e40c, "session wire codes");
static constexpr size_t acquire_v1_bytes = 24;
static constexpr size_t acquire_v2_bytes = 48;
static constexpr size_t grant_bytes = 24;
static constexpr size_t lease_bytes = 16;
static constexpr size_t query_bytes = 8;
static constexpr size_t caps_bytes = 40;
static constexpr UINT standard_profile = 0;
static constexpr UINT compatibility_profile = 1;
static constexpr UINT hdr_profile = 2;
static constexpr UINT hdr_connector_offset = 4;
static constexpr UINT sdr_connector_count = 5;
static constexpr UINT feature_render_select = 1;
static constexpr UINT feature_persistent = 2;

static void trace_message(PCWSTR message, bool failure)
{
    static const GUID provider = {0x94fa1d35, 0x769a, 0x48e4, {0x8f, 0x4f, 0xa0, 0x63, 0x3f, 0x67, 0xfd, 0x79}};
    REGHANDLE handle;
    if (EventRegister(&provider, nullptr, nullptr, &handle) == ERROR_SUCCESS) {
        EventWriteString(handle, failure ? 2 : 4, 0, message);
        EventUnregister(handle);
    }
}

static NTSTATUS trace_status(PCWSTR step, NTSTATUS status)
{
    WCHAR message[128];
    if (SUCCEEDED(StringCchPrintfW(message, ARRAYSIZE(message), L"%s: 0x%08lx", step, status))) {
        trace_message(message, !NT_SUCCESS(status));
    }
    return status;
}

extern "C" void rs_trace_frame_status(PCWSTR step, LUID adapter, HRESULT status, UINT64 frames)
{
    WCHAR message[160];
    if (SUCCEEDED(StringCchPrintfW(message, ARRAYSIZE(message),
        L"%s: 0x%08lx adapter=%08lx:%08lx frames=%llu", step, status,
        (ULONG)adapter.HighPart, adapter.LowPart, frames))) {
        trace_message(message, FAILED(status));
    }
}

typedef struct {
    volatile LONG64 generation;
    BOOLEAN adapter_initialized;
    BOOLEAN timer_enabled;
    BOOLEAN hdr_ready;
    BOOLEAN hdr_advertised;
    WDFTIMER timer;
    WDFWAITLOCK timer_lock;
    void *sessions;
} DeviceContext;
WDF_DECLARE_CONTEXT_TYPE(DeviceContext)

typedef struct {
    UINT64 generation;
    UINT profile;
    BOOLEAN persistent;
    WDFDEVICE device;
} AdapterContext;
WDF_DECLARE_CONTEXT_TYPE(AdapterContext)

struct HdrFrameState {
    volatile LONG references;
    SRWLOCK hdr_lock;
    IDDCX_HDR10_METADATA default_hdr;
    IDDCX_HDR10_METADATA frame_hdr;
    bool has_default_hdr;
    bool has_frame_hdr;
    bool reported_hdr;
};

typedef struct {
    void *volatile worker;
    const MonitorMode *modes;
    UINT mode_count;
    void *description;
    void *sessions;
    UINT64 lease;
    HdrFrameState *hdr;
    ULONG use_buffer2;
    // Signalled by the OS when the hardware cursor changes; see setup_hardware_cursor.
    HANDLE cursor_event;
} MonitorContext;
WDF_DECLARE_CONTEXT_TYPE(MonitorContext)

extern "C" void rs_release_hdr_state(HdrFrameState *state)
{
    if (state && InterlockedDecrement(&state->references) == 0) {
        HeapFree(GetProcessHeap(), 0, state);
    }
}

typedef struct {
    volatile LONG closed;
    bool namespace_root;
} FileContext;
WDF_DECLARE_CONTEXT_TYPE(FileContext)

static EVT_WDF_DRIVER_DEVICE_ADD device_add;
static EVT_WDF_DEVICE_D0_ENTRY device_d0_entry;
static EVT_WDF_DEVICE_D0_EXIT device_d0_exit;
static EVT_WDF_DEVICE_PREPARE_HARDWARE device_prepare_hardware;
static EVT_WDF_DEVICE_RELEASE_HARDWARE device_release_hardware;
static EVT_WDF_OBJECT_CONTEXT_DESTROY device_destroy;
static EVT_WDF_TIMER session_timer;
static EVT_WDF_DEVICE_FILE_CREATE session_file_create;
static EVT_WDF_FILE_CLEANUP session_file_cleanup;
static EVT_IDD_CX_DEVICE_IO_CONTROL session_control;
static EVT_WDF_OBJECT_CONTEXT_CLEANUP monitor_cleanup;
static EVT_WDF_OBJECT_CONTEXT_DESTROY monitor_destroy;
static EVT_IDD_CX_ADAPTER_INIT_FINISHED adapter_ready;
static EVT_IDD_CX_ADAPTER_COMMIT_MODES commit_modes;
static EVT_IDD_CX_PARSE_MONITOR_DESCRIPTION parse_modes;
static EVT_IDD_CX_MONITOR_GET_DEFAULT_DESCRIPTION_MODES default_modes;
static EVT_IDD_CX_MONITOR_QUERY_TARGET_MODES query_modes;
static EVT_IDD_CX_MONITOR_ASSIGN_SWAPCHAIN assign_swapchain;
static EVT_IDD_CX_MONITOR_UNASSIGN_SWAPCHAIN unassign_swapchain;
static EVT_IDD_CX_ADAPTER_QUERY_TARGET_INFO query_target_info;
static EVT_IDD_CX_PARSE_MONITOR_DESCRIPTION2 parse_modes2;
static EVT_IDD_CX_MONITOR_QUERY_TARGET_MODES2 query_modes2;
static EVT_IDD_CX_ADAPTER_COMMIT_MODES2 commit_modes2;
static EVT_IDD_CX_MONITOR_SET_DEFAULT_HDR_METADATA set_default_hdr;
static EVT_IDD_CX_MONITOR_SET_GAMMA_RAMP set_gamma_ramp;

static bool has_hdr_ddi()
{
    return IDD_IS_FIELD_AVAILABLE(IDD_CX_CLIENT_CONFIG, EvtIddCxAdapterQueryTargetInfo)
        && IDD_IS_FIELD_AVAILABLE(IDD_CX_CLIENT_CONFIG, EvtIddCxParseMonitorDescription2)
        && IDD_IS_FIELD_AVAILABLE(IDD_CX_CLIENT_CONFIG, EvtIddCxMonitorQueryTargetModes2)
        && IDD_IS_FIELD_AVAILABLE(IDD_CX_CLIENT_CONFIG, EvtIddCxAdapterCommitModes2)
        && IDD_IS_FIELD_AVAILABLE(IDD_CX_CLIENT_CONFIG, EvtIddCxMonitorSetDefaultHdrMetaData)
        && IDD_IS_FIELD_AVAILABLE(IDD_CX_CLIENT_CONFIG, EvtIddCxMonitorSetGammaRamp)
        && IDD_IS_FUNCTION_AVAILABLE(IddCxSwapChainReleaseAndAcquireBuffer2);
}

static bool has_render_select()
{
    return IDD_IS_FUNCTION_AVAILABLE(IddCxAdapterSetRenderAdapter);
}

extern "C" DRIVER_INITIALIZE DriverEntry;
extern "C" NTSTATUS DriverEntry(PDRIVER_OBJECT driver, PUNICODE_STRING registry_path)
{
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, device_add);
    return trace_status(L"WdfDriverCreate", WdfDriverCreate(driver, registry_path, WDF_NO_OBJECT_ATTRIBUTES, &config, WDF_NO_HANDLE));
}

static NTSTATUS device_add(WDFDRIVER driver, PWDFDEVICE_INIT init)
{
    UNREFERENCED_PARAMETER(driver);
    WDF_PNPPOWER_EVENT_CALLBACKS pnp;
    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnp);
    pnp.EvtDeviceD0Entry = device_d0_entry;
    pnp.EvtDeviceD0Exit = device_d0_exit;
    pnp.EvtDevicePrepareHardware = device_prepare_hardware;
    pnp.EvtDeviceReleaseHardware = device_release_hardware;
    WdfDeviceInitSetPnpPowerEventCallbacks(init, &pnp);

    WDF_FILEOBJECT_CONFIG files;
    WDF_FILEOBJECT_CONFIG_INIT(&files, session_file_create, WDF_NO_EVENT_CALLBACK, session_file_cleanup);
    files.AutoForwardCleanupClose = WdfFalse;
    WDF_OBJECT_ATTRIBUTES file_attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&file_attributes, FileContext);
    WdfDeviceInitSetFileObjectConfig(init, &files, &file_attributes);

    IDD_CX_CLIENT_CONFIG config;
    IDD_CX_CLIENT_CONFIG_INIT(&config);
    config.EvtIddCxDeviceIoControl = session_control;
    config.EvtIddCxAdapterInitFinished = adapter_ready;
    config.EvtIddCxAdapterCommitModes = commit_modes;
    config.EvtIddCxParseMonitorDescription = parse_modes;
    config.EvtIddCxMonitorGetDefaultDescriptionModes = default_modes;
    config.EvtIddCxMonitorQueryTargetModes = query_modes;
    config.EvtIddCxMonitorAssignSwapChain = assign_swapchain;
    config.EvtIddCxMonitorUnassignSwapChain = unassign_swapchain;
    if (has_hdr_ddi()) {
        config.EvtIddCxAdapterQueryTargetInfo = query_target_info;
        config.EvtIddCxParseMonitorDescription2 = parse_modes2;
        config.EvtIddCxMonitorQueryTargetModes2 = query_modes2;
        config.EvtIddCxAdapterCommitModes2 = commit_modes2;
        config.EvtIddCxMonitorSetDefaultHdrMetaData = set_default_hdr;
        config.EvtIddCxMonitorSetGammaRamp = set_gamma_ramp;
    }
    NTSTATUS status = trace_status(L"IddCxDeviceInitConfig", IddCxDeviceInitConfig(init, &config));
    if (!NT_SUCCESS(status)) return status;

    WDFDEVICE device;
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, DeviceContext);
    attributes.EvtDestroyCallback = device_destroy;
    status = trace_status(L"WdfDeviceCreate", WdfDeviceCreate(&init, &attributes, &device));
    if (!NT_SUCCESS(status)) return status;
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    context->sessions = rs_create_sessions();
    WDF_OBJECT_ATTRIBUTES children;
    WDF_OBJECT_ATTRIBUTES_INIT(&children);
    children.ParentObject = device;
    status = WdfWaitLockCreate(&children, &context->timer_lock);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfWaitLockCreate", status);
    WDF_TIMER_CONFIG timer;
    WDF_TIMER_CONFIG_INIT(&timer, session_timer);
    timer.AutomaticSerialization = FALSE;
    status = WdfTimerCreate(&timer, &children, &context->timer);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfTimerCreate", status);
    status = WdfDeviceCreateDeviceInterface(device, &session_interface, nullptr);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfDeviceCreateDeviceInterface", status);
    return trace_status(L"IddCxDeviceInitialize", IddCxDeviceInitialize(device));
}

static void device_destroy(WDFOBJECT device)
{
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    if (context->sessions) rs_destroy_sessions(context->sessions);
}

static NTSTATUS publish_hdr_capability(WDFDEVICE device, bool available)
{
    WDF_DEVICE_INTERFACE_PROPERTY_DATA property;
    WDF_DEVICE_INTERFACE_PROPERTY_DATA_INIT(&property, &session_interface, &hdr_property);
    DEVPROP_BOOLEAN value = available ? DEVPROP_TRUE : DEVPROP_FALSE;
    return WdfDeviceAssignInterfaceProperty(device, &property, DEVPROP_TYPE_BOOLEAN, sizeof(value), &value);
}

static void session_timer(WDFTIMER timer)
{
    auto device = (WDFDEVICE)WdfTimerGetParentObject(timer);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    rs_sessions_tick(context->sessions);
    WdfWaitLockAcquire(context->timer_lock, nullptr);
    if (context->timer_enabled) {
        if (context->hdr_ready && !context->hdr_advertised) {
            // Publish after PnP start. If it is still in progress, the next tick retries.
            context->hdr_advertised = NT_SUCCESS(publish_hdr_capability(device, true));
        }
        WdfTimerStart(timer, WDF_REL_TIMEOUT_IN_MS(1000));
    }
    WdfWaitLockRelease(context->timer_lock);
}

static void start_sessions(DeviceContext *context)
{
    rs_sessions_set_power(context->sessions, TRUE);
    WdfWaitLockAcquire(context->timer_lock, nullptr);
    context->timer_enabled = TRUE;
    WdfTimerStart(context->timer, WDF_REL_TIMEOUT_IN_MS(1000));
    WdfWaitLockRelease(context->timer_lock);
}

static NTSTATUS device_d0_exit(WDFDEVICE device, WDF_POWER_DEVICE_STATE target)
{
    UNREFERENCED_PARAMETER(target);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    WdfWaitLockAcquire(context->timer_lock, nullptr);
    context->timer_enabled = FALSE;
    if (context->hdr_advertised) {
        trace_status(L"HDR10/ClearCapability", publish_hdr_capability(device, false));
        context->hdr_advertised = FALSE;
    }
    WdfWaitLockRelease(context->timer_lock);
    rs_sessions_set_power(context->sessions, FALSE);
    WdfTimerStop(context->timer, TRUE);
    return STATUS_SUCCESS;
}

static NTSTATUS device_prepare_hardware(WDFDEVICE device, WDFCMRESLIST raw, WDFCMRESLIST translated)
{
    UNREFERENCED_PARAMETER(device);
    UNREFERENCED_PARAMETER(raw);
    UNREFERENCED_PARAMETER(translated);
    return STATUS_SUCCESS;
}

static NTSTATUS device_release_hardware(WDFDEVICE device, WDFCMRESLIST translated)
{
    UNREFERENCED_PARAMETER(translated);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    auto generation = static_cast<UINT64>(InterlockedIncrement64(&context->generation));
    rs_sessions_forget_adapter(context->sessions, generation);
    WdfWaitLockAcquire(context->timer_lock, nullptr);
    context->hdr_ready = FALSE;
    WdfWaitLockRelease(context->timer_lock);
    context->adapter_initialized = FALSE;
    return STATUS_SUCCESS;
}

extern "C" LONG rs_is_file_closed(UINT_PTR identity)
{
    auto file = reinterpret_cast<WDFFILEOBJECT>(identity);
    return InterlockedCompareExchange(&WdfObjectGet_FileContext(file)->closed, 0, 0);
}

static void session_file_create(WDFDEVICE device, WDFREQUEST request, WDFFILEOBJECT file)
{
    UNREFERENCED_PARAMETER(device);
    if (file) {
        PCUNICODE_STRING name = WdfFileObjectGetFileName(file);
        WdfObjectGet_FileContext(file)->namespace_root = name && name->Length == 0;
    }
    WdfRequestComplete(request, STATUS_SUCCESS);
}

static void session_file_cleanup(WDFFILEOBJECT file)
{
    InterlockedExchange(&WdfObjectGet_FileContext(file)->closed, TRUE);
    DeviceContext *context = WdfObjectGet_DeviceContext(WdfFileObjectGetDevice(file));
    rs_sessions_file_closed(context->sessions, reinterpret_cast<UINT_PTR>(file));
}

static void session_control(WDFDEVICE device, WDFREQUEST request,
    size_t output_length, size_t input_length, ULONG code)
{
    // The accepted input sizes and the minimum response of each command.
    // Rust validates the content again before anything changes.
    size_t response = 0;
    bool size_ok = false;
    switch (code) {
    case acquire_monitor:
        size_ok = (input_length == acquire_v1_bytes || input_length == acquire_v2_bytes) && output_length >= grant_bytes;
        response = grant_bytes;
        break;
    case renew_monitor:
    case release_monitor:
        size_ok = input_length == lease_bytes && output_length == 0;
        break;
    case query_driver:
        size_ok = input_length == query_bytes && output_length >= caps_bytes;
        response = caps_bytes;
        break;
    default:
        WdfRequestComplete(request, STATUS_INVALID_DEVICE_REQUEST);
        return;
    }
    WDFFILEOBJECT file = WdfRequestGetFileObject(request);
    if (!file || !WdfObjectGet_FileContext(file)->namespace_root ||
        WdfRequestGetRequestorMode(request) != UserMode || WdfRequestIsFromUserModeDriver(request)) {
        WdfRequestComplete(request, STATUS_ACCESS_DENIED);
        return;
    }
    if (!size_ok) {
        WdfRequestComplete(request, response && output_length < response ? STATUS_BUFFER_TOO_SMALL : STATUS_INVALID_PARAMETER);
        return;
    }
    PVOID input;
    NTSTATUS status = WdfRequestRetrieveInputBuffer(request, input_length, &input, nullptr);
    if (!NT_SUCCESS(status)) {
        WdfRequestComplete(request, status);
        return;
    }
    // METHOD_BUFFERED can alias input and output.
    BYTE copy[acquire_v2_bytes];
    CopyMemory(copy, input, input_length);
    PVOID output = nullptr;
    if (response) {
        status = WdfRequestRetrieveOutputBuffer(request, response, &output, nullptr);
        if (!NT_SUCCESS(status)) {
            WdfRequestComplete(request, status);
            return;
        }
    }
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    size_t written = 0;
    status = rs_sessions_control(context->sessions, reinterpret_cast<UINT_PTR>(file), code,
        copy, input_length, static_cast<BYTE *>(output), response ? response : 0, &written);
    WdfRequestCompleteWithInformation(request, status, NT_SUCCESS(status) ? written : 0);
}

// A DWORD from the device's hardware key, or `fallback` when it is absent.
static NTSTATUS read_device_dword(WDFDEVICE device, PCWSTR value, ULONG fallback, ULONG *result)
{
    *result = fallback;
    WDFKEY key;
    NTSTATUS status = WdfDeviceOpenRegistryKey(device, PLUGPLAY_REGKEY_DEVICE, KEY_READ,
        WDF_NO_OBJECT_ATTRIBUTES, &key);
    if (NT_SUCCESS(status)) {
        UNICODE_STRING name;
        name.Buffer = const_cast<PWSTR>(value);
        name.Length = static_cast<USHORT>(wcslen(value) * sizeof(WCHAR));
        name.MaximumLength = name.Length + sizeof(WCHAR);
        status = WdfRegistryQueryULong(key, &name, result);
        WdfRegistryClose(key);
    }
    if (status == STATUS_OBJECT_NAME_NOT_FOUND || status == STATUS_OBJECT_PATH_NOT_FOUND) {
        *result = fallback;
        return STATUS_SUCCESS;
    }
    return status;
}

// HDR10 is the default wherever IddCx 1.10 offers it: each lease still picks SDR or HDR.
// ModeProfile is a diagnostic override, so an explicit Standard or Compatibility stays.
static UINT read_mode_profile(WDFDEVICE device)
{
    const UINT default_profile = has_hdr_ddi() ? hdr_profile : standard_profile;
    ULONG profile;
    NTSTATUS status = read_device_dword(device, L"ModeProfile", default_profile, &profile);
    if (!NT_SUCCESS(status) || profile > hdr_profile) {
        trace_status(L"ModeProfile: using compatibility catalog for invalid setting",
            NT_SUCCESS(status) ? STATUS_INVALID_PARAMETER : status);
        profile = compatibility_profile;
    }
    if (profile == hdr_profile && !has_hdr_ddi()) {
        trace_status(L"ModeProfile/HDR10 requires IddCx 1.10", STATUS_NOT_SUPPORTED);
        profile = standard_profile;
    }
    trace_status(profile == hdr_profile ? L"ModeProfile/HDR10" :
        profile ? L"ModeProfile/Compatibility" : L"ModeProfile/Standard", STATUS_SUCCESS);
    return profile;
}

// RSV0001 makes Windows extend the desktop onto it, so it exists only on request,
// for a computer without a physical display.
static bool read_persistent_monitor(WDFDEVICE device)
{
    ULONG persistent;
    NTSTATUS status = read_device_dword(device, L"PersistentMonitor", 0, &persistent);
    if (!NT_SUCCESS(status)) {
        trace_status(L"PersistentMonitor: ignoring unreadable setting", status);
        return false;
    }
    if (persistent) trace_status(L"PersistentMonitor/Enabled", STATUS_SUCCESS);
    return persistent != 0;
}

static NTSTATUS device_d0_entry(WDFDEVICE device, WDF_POWER_DEVICE_STATE previous)
{
    UNREFERENCED_PARAMETER(previous);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    if (context->adapter_initialized) {
        start_sessions(context);
        return STATUS_SUCCESS;
    }

    IDDCX_ENDPOINT_VERSION version = {0};
    version.Size = sizeof(version);
    version.MajorVer = 1;

    const UINT profile = read_mode_profile(device);
    IDDCX_ADAPTER_CAPS caps = {0};
    caps.Size = sizeof(caps);
    caps.MaxMonitorsSupported = sdr_connector_count;
    if (profile == hdr_profile) {
        caps.Flags = IDDCX_ADAPTER_FLAGS_CAN_PROCESS_FP16;
        // The HDR connectors have fixed capabilities even if IddCx queries them
        // before IddCxAdapterInitAsync has returned the adapter's context.
        caps.MaxMonitorsSupported += hdr_connector_offset;
    }
    caps.EndPointDiagnostics.Size = sizeof(caps.EndPointDiagnostics);
    caps.EndPointDiagnostics.GammaSupport = IDDCX_FEATURE_IMPLEMENTATION_NONE;
    caps.EndPointDiagnostics.TransmissionType = IDDCX_TRANSMISSION_TYPE_WIRED_OTHER;
    caps.EndPointDiagnostics.pEndPointFriendlyName = L"Rustyshine Virtual Display";
    caps.EndPointDiagnostics.pEndPointManufacturerName = L"Rustyshine";
    caps.EndPointDiagnostics.pEndPointModelName = L"Rustyshine VD";
    caps.EndPointDiagnostics.pFirmwareVersion = &version;
    caps.EndPointDiagnostics.pHardwareVersion = &version;

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, AdapterContext);
    IDARG_IN_ADAPTER_INIT input = {device, &caps, &attributes};
    IDARG_OUT_ADAPTER_INIT output;
    NTSTATUS status = trace_status(L"IddCxAdapterInitAsync", IddCxAdapterInitAsync(&input, &output));
    if (NT_SUCCESS(status)) {
        // The asynchronous completion uses the returned adapter's context, as in IddSample.
        AdapterContext *adapter = WdfObjectGet_AdapterContext(output.AdapterObject);
        adapter->profile = profile;
        adapter->persistent = read_persistent_monitor(device);
        adapter->generation = static_cast<UINT64>(InterlockedCompareExchange64(&context->generation, 0, 0));
        adapter->device = device;
        context->adapter_initialized = TRUE;
        start_sessions(context);
    }
    return status;
}

static NTSTATUS adapter_ready(IDDCX_ADAPTER adapter, const IDARG_IN_ADAPTER_INIT_FINISHED *input)
{
    if (!NT_SUCCESS(input->AdapterInitStatus)) return input->AdapterInitStatus;

    AdapterContext *context = WdfObjectGet_AdapterContext(adapter);
    if (!context->device) return STATUS_DEVICE_NOT_READY;
    DeviceContext *device = WdfObjectGet_DeviceContext(context->device);
    if (context->generation != static_cast<UINT64>(InterlockedCompareExchange64(&device->generation, 0, 0))) {
        return STATUS_DEVICE_NOT_READY;
    }
    NTSTATUS status = STATUS_SUCCESS;
    UINT features = has_render_select() ? feature_render_select : 0;
    if (context->persistent) {
        // RSV0001 always shows the SDR catalog. Session monitors work without it.
        const UINT base_profile = context->profile == hdr_profile ? standard_profile : context->profile;
        status = trace_status(L"AdapterReady/PersistentMonitor", rs_monitor_arrive(adapter, base_profile));
        if (NT_SUCCESS(status)) features |= feature_persistent;
    }
    rs_sessions_bind(device->sessions, reinterpret_cast<UINT_PTR>(adapter), context->profile, features, context->generation);
    trace_status(L"AdapterReady/Sessions", STATUS_SUCCESS);
    if (context->profile == hdr_profile) {
        WdfWaitLockAcquire(device->timer_lock, nullptr);
        if (context->generation == static_cast<UINT64>(InterlockedCompareExchange64(&device->generation, 0, 0))) {
            device->hdr_ready = TRUE;
        }
        WdfWaitLockRelease(device->timer_lock);
    }
    return status;
}

// Takes the description on every path: the monitor frees it on destroy, a failed creation here.
static NTSTATUS publish_monitor(IDDCX_ADAPTER adapter, const DescriptionView &description,
    UINT connector, const GUID &container, void *sessions, UINT64 lease,
    IDDCX_MONITOR *monitor, IDARG_OUT_MONITORARRIVAL *arrival)
{
    IDDCX_MONITOR_INFO info = {0};
    info.Size = sizeof(info);
    info.MonitorType = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL;
    info.ConnectorIndex = connector;
    info.MonitorDescription.Size = sizeof(info.MonitorDescription);
    info.MonitorDescription.Type = IDDCX_MONITOR_DESCRIPTION_TYPE_EDID;
    info.MonitorDescription.DataSize = description.edid_size;
    info.MonitorDescription.pData = const_cast<BYTE *>(description.edid);
    info.MonitorContainerId = container;

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, MonitorContext);
    attributes.EvtCleanupCallback = monitor_cleanup;
    attributes.EvtDestroyCallback = monitor_destroy;
    IDARG_IN_MONITORCREATE input = {&attributes, &info};
    IDARG_OUT_MONITORCREATE output;
    NTSTATUS status = IddCxMonitorCreate(adapter, &input, &output);
    if (!NT_SUCCESS(status)) {
        rs_free_description(description.owner);
        return status;
    }
    MonitorContext *context = WdfObjectGet_MonitorContext(output.MonitorObject);
    context->modes = description.modes;
    context->mode_count = description.mode_count;
    context->description = description.owner;
    context->sessions = sessions;
    context->lease = lease;
    context->use_buffer2 = WdfObjectGet_AdapterContext(adapter)->profile == hdr_profile;
    if (connector >= sdr_connector_count) {
        context->hdr = static_cast<HdrFrameState *>(HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, sizeof(HdrFrameState)));
        if (!context->hdr) {
            WdfObjectDelete(output.MonitorObject);
            return STATUS_INSUFFICIENT_RESOURCES;
        }
        context->hdr->references = 1;
        InitializeSRWLock(&context->hdr->hdr_lock);
    }
    status = IddCxMonitorArrival(output.MonitorObject, arrival);
    if (NT_SUCCESS(status)) {
        *monitor = output.MonitorObject;
    } else {
        // This object never arrived. A successfully arrived object uses Departure.
        WdfObjectDelete(output.MonitorObject);
    }
    return status;
}

extern "C" NTSTATUS rs_publish_monitor(IDDCX_ADAPTER adapter, const DescriptionView *description)
{
    static const GUID container = {0x704f398c, 0xb775, 0x4bb0, {0xa3, 0x57, 0xdf, 0x91, 0x42, 0x28, 0x6b, 0x10}};
    IDDCX_MONITOR monitor;
    IDARG_OUT_MONITORARRIVAL arrival;
    return publish_monitor(adapter, *description, 0, container, nullptr, 0, &monitor, &arrival);
}

struct SessionTarget {
    ULONG low;
    LONG high;
    UINT id;
};
static_assert(sizeof(SessionTarget) == 12, "Rust session target ABI");

extern "C" NTSTATUS rs_publish_session_monitor(IDDCX_ADAPTER adapter, UINT connector, UINT64 lease, const BYTE *client,
    const DescriptionView *description, UINT_PTR *identity, SessionTarget *target)
{
    GUID container;
    CopyMemory(&container, client, sizeof(container));
    IDDCX_MONITOR monitor;
    IDARG_OUT_MONITORARRIVAL arrival;
    void *sessions = WdfObjectGet_DeviceContext(WdfObjectGet_AdapterContext(adapter)->device)->sessions;
    if (description->hdr) connector += hdr_connector_offset;
    NTSTATUS status = publish_monitor(adapter, *description, connector, container, sessions, lease, &monitor, &arrival);
    if (NT_SUCCESS(status)) {
        *identity = reinterpret_cast<UINT_PTR>(monitor);
        *target = {arrival.OsAdapterLuid.LowPart, arrival.OsAdapterLuid.HighPart, arrival.OsTargetId};
    }
    return trace_status(L"SessionMonitor/Arrival", status);
}

extern "C" NTSTATUS rs_depart_session_monitor(UINT_PTR identity)
{
    return trace_status(L"SessionMonitor/Departure", IddCxMonitorDeparture(reinterpret_cast<IDDCX_MONITOR>(identity)));
}

// A preference for the whole adapter. Windows may still choose another GPU,
// for example when the preferred one is stopped.
extern "C" void rs_set_render_adapter(IDDCX_ADAPTER adapter, ULONG low, LONG high)
{
    if (!has_render_select()) return;
    IDARG_IN_ADAPTERSETRENDERADAPTER input = {};
    input.PreferredRenderAdapter.LowPart = low;
    input.PreferredRenderAdapter.HighPart = high;
    IddCxAdapterSetRenderAdapter(adapter, &input);
    rs_trace_frame_status(L"Adapter/PreferredRenderAdapter", input.PreferredRenderAdapter, S_OK, 0);
}

static NTSTATUS commit_modes(IDDCX_ADAPTER adapter, const IDARG_IN_COMMITMODES *input)
{
    UNREFERENCED_PARAMETER(adapter);
    UNREFERENCED_PARAMETER(input);
    return STATUS_SUCCESS;
}

static NTSTATUS query_target_info(IDDCX_ADAPTER adapter, IDARG_IN_QUERYTARGET_INFO *input,
    IDARG_OUT_QUERYTARGET_INFO *output)
{
    UNREFERENCED_PARAMETER(adapter);
    *output = {};
    if (input->ConnectorIndex >= sdr_connector_count) {
        output->TargetCaps = IDDCX_TARGET_CAPS_WIDE_COLOR_SPACE | IDDCX_TARGET_CAPS_HIGH_COLOR_SPACE;
    }
    return STATUS_SUCCESS;
}

static NTSTATUS commit_modes2(IDDCX_ADAPTER adapter, const IDARG_IN_COMMITMODES2 *input)
{
    UNREFERENCED_PARAMETER(adapter);
    for (UINT i = 0; i < input->PathCount; ++i) {
        const auto &path = input->pPaths[i];
        if ((path.Flags & IDDCX_PATH_FLAGS_ACTIVE) &&
            path.WireFormatInfo.ColorSpace == IDDCX_COLOR_SPACE_G2084_P2020) {
            if (!WdfObjectGet_MonitorContext(path.MonitorObject)->hdr) return STATUS_NOT_SUPPORTED;
            trace_status(L"CommitModes2/HDR10 PQ BT.2020", STATUS_SUCCESS);
        }
    }
    return STATUS_SUCCESS;
}

static NTSTATUS set_default_hdr(IDDCX_MONITOR monitor, const IDARG_IN_MONITOR_SET_DEFAULT_HDR_METADATA *input)
{
    if (input->Type != IDDCX_HDRMETADATA_TYPE_HDR10 ||
        input->Size != sizeof(IDDCX_HDR10_METADATA) || !input->Data.pHdr10) {
        return STATUS_INVALID_PARAMETER;
    }
    auto *state = WdfObjectGet_MonitorContext(monitor)->hdr;
    if (!state) return STATUS_NOT_SUPPORTED;
    AcquireSRWLockExclusive(&state->hdr_lock);
    state->default_hdr = *input->Data.pHdr10;
    state->has_default_hdr = true;
    ReleaseSRWLockExclusive(&state->hdr_lock);
    return STATUS_SUCCESS;
}

static NTSTATUS set_gamma_ramp(IDDCX_MONITOR monitor, const IDARG_IN_SET_GAMMARAMP *input)
{
    UNREFERENCED_PARAMETER(monitor);
    if (input->Type == IDDCX_GAMMARAMP_TYPE_DEFAULT) return STATUS_SUCCESS;
    if (input->Type != IDDCX_GAMMARAMP_TYPE_3x4_COLORSPACE_TRANSFORM ||
        input->GammaRampSizeInBytes != sizeof(IDDCX_GAMMARAMP_3X4_COLORSPACE_TRANSFORM) ||
        !input->pGammaRampData) return STATUS_NOT_SUPPORTED;
    // The virtual sink has no scanout. This output transform cannot be applied
    // by the sink to compositor surfaces captured separately by the stream host.
    return trace_status(L"GammaRamp3x4/VirtualSink", STATUS_SUCCESS);
}

static DISPLAYCONFIG_VIDEO_SIGNAL_INFO signal_info(const MonitorMode &mode, BOOL target)
{
    DISPLAYCONFIG_VIDEO_SIGNAL_INFO info = {0};
    info.activeSize.cx = mode.width;
    info.activeSize.cy = mode.height;
    info.totalSize.cx = mode.total_width;
    info.totalSize.cy = mode.total_height;
    info.vSyncFreq.Numerator = mode.refresh_numerator;
    info.vSyncFreq.Denominator = mode.refresh_denominator;
    info.hSyncFreq.Numerator = mode.total_height * mode.refresh_numerator;
    info.hSyncFreq.Denominator = mode.refresh_denominator;
    const UINT64 pixel_rate_numerator = (UINT64)info.hSyncFreq.Numerator * mode.total_width;
    info.pixelRate = (pixel_rate_numerator + mode.refresh_denominator / 2) / mode.refresh_denominator;
    info.AdditionalSignalInfo.videoStandard = 255;
    info.AdditionalSignalInfo.vSyncFreqDivider = target ? 1 : 0;
    info.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
    return info;
}

// The modes of an EDID, in a buffer from Windows. Counting happens with a null buffer.
struct DescribedModes {
    UINT count = 0;
    UINT hdr = 0;
    bool valid = false;
};

static DescribedModes describe(const IDDCX_MONITOR_DESCRIPTION &description, MonitorMode *output, UINT capacity)
{
    DescribedModes result;
    if (description.Type != IDDCX_MONITOR_DESCRIPTION_TYPE_EDID) return result;
    result.valid = rs_describe_modes(static_cast<const BYTE *>(description.pData), description.DataSize,
        output, capacity, &result.count, &result.hdr) != 0;
    return result;
}

static IDDCX_BITS_PER_COMPONENT rgb_depths(bool hdr)
{
    return hdr ? IDDCX_BITS_PER_COMPONENT_8 | IDDCX_BITS_PER_COMPONENT_10 : IDDCX_BITS_PER_COMPONENT_8;
}

// Parse once into a heap buffer, then fill the IddCx structures of either callback version.
template <typename Mode, typename Fill>
static NTSTATUS parse_into(const IDDCX_MONITOR_DESCRIPTION &description, UINT capacity, Mode *output,
    IDARG_OUT_PARSEMONITORDESCRIPTION *result, Fill fill)
{
    DescribedModes counted = describe(description, nullptr, 0);
    result->MonitorModeBufferOutputCount = counted.count;
    result->PreferredMonitorModeIdx = counted.count ? 0 : NO_PREFERRED_MODE;
    if (!counted.valid || !counted.count) {
        return trace_status(L"ParseMonitorDescription/UnsupportedDescription", STATUS_INVALID_PARAMETER);
    }
    if (!output || !capacity) return STATUS_SUCCESS;
    if (capacity < counted.count) return STATUS_BUFFER_TOO_SMALL;
    auto *modes = static_cast<MonitorMode *>(HeapAlloc(GetProcessHeap(), 0, sizeof(MonitorMode) * counted.count));
    if (!modes) return STATUS_INSUFFICIENT_RESOURCES;
    DescribedModes parsed = describe(description, modes, counted.count);
    NTSTATUS status = parsed.valid && parsed.count == counted.count ? STATUS_SUCCESS : STATUS_INVALID_PARAMETER;
    if (NT_SUCCESS(status)) {
        for (UINT i = 0; i < counted.count; ++i) fill(output[i], modes[i], parsed.hdr != 0);
    }
    HeapFree(GetProcessHeap(), 0, modes);
    return status;
}

static NTSTATUS parse_modes(const IDARG_IN_PARSEMONITORDESCRIPTION *input, IDARG_OUT_PARSEMONITORDESCRIPTION *output)
{
    return parse_into(input->MonitorDescription, input->MonitorModeBufferInputCount, input->pMonitorModes, output,
        [](IDDCX_MONITOR_MODE &mode, const MonitorMode &source, bool) {
            mode = {};
            mode.Size = sizeof(mode);
            mode.Origin = IDDCX_MONITOR_MODE_ORIGIN_MONITORDESCRIPTOR;
            mode.MonitorVideoSignalInfo = signal_info(source, FALSE);
        });
}

static NTSTATUS parse_modes2(const IDARG_IN_PARSEMONITORDESCRIPTION2 *input, IDARG_OUT_PARSEMONITORDESCRIPTION *output)
{
    return parse_into(input->MonitorDescription, input->MonitorModeBufferInputCount, input->pMonitorModes, output,
        [](IDDCX_MONITOR_MODE2 &mode, const MonitorMode &source, bool hdr) {
            mode = {};
            mode.Size = sizeof(mode);
            mode.Origin = IDDCX_MONITOR_MODE_ORIGIN_MONITORDESCRIPTOR;
            mode.MonitorVideoSignalInfo = signal_info(source, FALSE);
            mode.BitsPerComponent.Rgb = rgb_depths(hdr);
        });
}

static NTSTATUS default_modes(IDDCX_MONITOR monitor, const IDARG_IN_GETDEFAULTDESCRIPTIONMODES *input, IDARG_OUT_GETDEFAULTDESCRIPTIONMODES *output)
{
    const auto *context = WdfObjectGet_MonitorContext(monitor);
    const UINT count = context->mode_count;
    output->DefaultMonitorModeBufferOutputCount = count;
    output->PreferredMonitorModeIdx = count ? 0 : NO_PREFERRED_MODE;
    if (!count) return STATUS_INVALID_PARAMETER;
    if (!input->pDefaultMonitorModes || !input->DefaultMonitorModeBufferInputCount) return STATUS_SUCCESS;
    if (input->DefaultMonitorModeBufferInputCount < count) return STATUS_BUFFER_TOO_SMALL;
    for (UINT index = 0; index < count; ++index) {
        IDDCX_MONITOR_MODE mode = {};
        mode.Size = sizeof(mode);
        mode.Origin = IDDCX_MONITOR_MODE_ORIGIN_DRIVER;
        mode.MonitorVideoSignalInfo = signal_info(context->modes[index], FALSE);
        input->pDefaultMonitorModes[index] = mode;
    }
    return STATUS_SUCCESS;
}

static NTSTATUS query_modes(IDDCX_MONITOR monitor, const IDARG_IN_QUERYTARGETMODES *input, IDARG_OUT_QUERYTARGETMODES *output)
{
    // The OS may override the description. The connector's target capabilities are fixed.
    const auto *context = WdfObjectGet_MonitorContext(monitor);
    const UINT count = context->mode_count;
    output->TargetModeBufferOutputCount = count;
    if (!count) return trace_status(L"QueryTargetModes/UnsupportedDescription", STATUS_INVALID_PARAMETER);
    if (!input->pTargetModes || !input->TargetModeBufferInputCount) return STATUS_SUCCESS;
    if (input->TargetModeBufferInputCount < count) return STATUS_BUFFER_TOO_SMALL;
    for (UINT index = 0; index < count; ++index) {
        IDDCX_TARGET_MODE mode = {0};
        mode.Size = sizeof(mode);
        mode.TargetVideoSignalInfo.targetVideoSignalInfo = signal_info(context->modes[index], TRUE);
        input->pTargetModes[index] = mode;
    }
    return STATUS_SUCCESS;
}

static NTSTATUS query_modes2(IDDCX_MONITOR monitor, const IDARG_IN_QUERYTARGETMODES2 *input, IDARG_OUT_QUERYTARGETMODES *output)
{
    const auto *context = WdfObjectGet_MonitorContext(monitor);
    const UINT count = context->mode_count;
    output->TargetModeBufferOutputCount = count;
    if (!count) return STATUS_INVALID_PARAMETER;
    if (!input->pTargetModes || !input->TargetModeBufferInputCount) return STATUS_SUCCESS;
    if (input->TargetModeBufferInputCount < count) return STATUS_BUFFER_TOO_SMALL;
    for (UINT i = 0; i < count; ++i) {
        auto &mode = input->pTargetModes[i];
        mode = {};
        mode.Size = sizeof(mode);
        mode.TargetVideoSignalInfo.targetVideoSignalInfo = signal_info(context->modes[i], TRUE);
        mode.BitsPerComponent.Rgb = rgb_depths(context->hdr != nullptr);
    }
    return STATUS_SUCCESS;
}

static void stop_monitor_worker(IDDCX_MONITOR monitor)
{
    MonitorContext *context = WdfObjectGet_MonitorContext(monitor);
    void *worker = InterlockedExchangePointer(&context->worker, nullptr);
    if (worker) rs_stop_frames(worker);
}

static void monitor_cleanup(WDFOBJECT monitor)
{
    MonitorContext *context = WdfObjectGet_MonitorContext(monitor);
    if (context->sessions) rs_sessions_monitor_gone(context->sessions, context->lease);
    stop_monitor_worker((IDDCX_MONITOR)monitor);
}

static void monitor_destroy(WDFOBJECT monitor)
{
    MonitorContext *context = WdfObjectGet_MonitorContext(monitor);
    rs_release_hdr_state(context->hdr);
    rs_free_description(context->description);
    if (context->cursor_event) CloseHandle(context->cursor_event);
}

// Without a hardware cursor Windows draws the pointer into this monitor's frames, and Desktop
// Duplication reports no pointer at all: the host can neither leave it out of the picture for
// a client that draws it nor draw it itself (it moved a frame and a round trip late, in the
// video). With one, the pointer stays out of the frames and Desktop Duplication reports its
// position and shape, as on a physical monitor. This driver shows nothing, so it never reads
// the cursor the event announces; capture takes it from Desktop Duplication.
static void setup_hardware_cursor(IDDCX_MONITOR monitor, MonitorContext *context)
{
    if (!context->cursor_event) {
        context->cursor_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (!context->cursor_event) {
            trace_status(L"Monitor/HardwareCursorEvent", STATUS_INSUFFICIENT_RESOURCES);
            return;
        }
    }
    IDARG_IN_SETUP_HWCURSOR input = {};
    input.CursorInfo.Size = sizeof(input.CursorInfo);
    input.CursorInfo.ColorXorCursorSupport = IDDCX_XOR_CURSOR_SUPPORT_FULL;
    input.CursorInfo.AlphaCursorSupport = TRUE;
    // The largest pointer Windows draws, at the largest accessibility size.
    input.CursorInfo.MaxX = 256;
    input.CursorInfo.MaxY = 256;
    input.hNewCursorDataAvailable = context->cursor_event;
    trace_status(L"Monitor/SetupHardwareCursor", IddCxMonitorSetupHardwareCursor(monitor, &input));
}

static NTSTATUS assign_swapchain(IDDCX_MONITOR monitor, const IDARG_IN_SETSWAPCHAIN *input)
{
    stop_monitor_worker(monitor);
    MonitorContext *context = WdfObjectGet_MonitorContext(monitor);
    auto *state = context->hdr;
    if (state) {
        InterlockedIncrement(&state->references);
        AcquireSRWLockExclusive(&state->hdr_lock);
        state->has_frame_hdr = false;
        state->reported_hdr = false;
        ReleaseSRWLockExclusive(&state->hdr_lock);
    }
    context->worker = rs_start_frames(input->hSwapChain, input->hNextSurfaceAvailable, input->RenderAdapterLuid,
        state, context->use_buffer2);
    if (!context->worker) return STATUS_GRAPHICS_INDIRECT_DISPLAY_ABANDON_SWAPCHAIN;
    // Each swapchain the OS assigns starts with a software cursor.
    setup_hardware_cursor(monitor, context);
    return STATUS_SUCCESS;
}

static NTSTATUS unassign_swapchain(IDDCX_MONITOR monitor)
{
    stop_monitor_worker(monitor);
    return STATUS_SUCCESS;
}

extern "C" HRESULT rs_bind_swapchain(IDDCX_SWAPCHAIN swapchain, IDXGIDevice *device)
{
    IDARG_IN_SWAPCHAINSETDEVICE input = {device};
    return IddCxSwapChainSetDevice(swapchain, &input);
}

extern "C" HRESULT rs_process_frame(IDDCX_SWAPCHAIN swapchain, HdrFrameState *state, ULONG use_buffer2)
{
    if (use_buffer2) {
        IDARG_IN_RELEASEANDACQUIREBUFFER2 input = {sizeof(input), FALSE};
        IDARG_OUT_RELEASEANDACQUIREBUFFER2 buffer = {};
        buffer.MetaData.Size = sizeof(buffer.MetaData);
        HRESULT result = IddCxSwapChainReleaseAndAcquireBuffer2(swapchain, &input, &buffer);
        if (result != S_OK) return result;
        const auto &metadata = buffer.MetaData;
        if (metadata.pSurface) metadata.pSurface->Release();
        if (state && (metadata.ValidFlags & IDDCX_METADATA2_VALID_FLAGS_HDR10METADATA)) {
            const auto &frame = metadata.Hdr10FrameMetaData;
            AcquireSRWLockExclusive(&state->hdr_lock);
            if (frame.Type == IDDCX_HDR10_FRAME_METADATA_TYPE_NEW) {
                state->frame_hdr = frame.NewMetaData;
                state->has_frame_hdr = true;
            } else if (frame.Type == IDDCX_HDR10_FRAME_METADATA_TYPE_DEFAULT) {
                state->frame_hdr = state->default_hdr;
                state->has_frame_hdr = state->has_default_hdr;
            }
            const bool first_hdr_metadata = state->has_frame_hdr && !state->reported_hdr;
            state->reported_hdr |= first_hdr_metadata;
            ReleaseSRWLockExclusive(&state->hdr_lock);
            if (first_hdr_metadata) trace_status(L"SwapChain/FirstHDR10Metadata", STATUS_SUCCESS);
        }
        return IddCxSwapChainFinishedProcessingFrame(swapchain);
    }
    IDARG_OUT_RELEASEANDACQUIREBUFFER buffer;
    HRESULT result = IddCxSwapChainReleaseAndAcquireBuffer(swapchain, &buffer);
    if (FAILED(result) || result == E_PENDING) return result;
    if (buffer.MetaData.pSurface) buffer.MetaData.pSurface->Release();
    return IddCxSwapChainFinishedProcessingFrame(swapchain);
}

extern "C" void rs_delete_swapchain(IDDCX_SWAPCHAIN swapchain)
{
    WdfObjectDelete(swapchain);
}
