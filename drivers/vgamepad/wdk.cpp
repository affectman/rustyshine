// WDF glue for the gamepad driver. WDF's inline DDIs stay on the C side of the
// ABI; Rust owns the pads, their reports and every VHF call.
#include <ntstatus.h>
#define WIN32_NO_STATUS
#include <windows.h>
#include <evntprov.h>
#include <strsafe.h>
#include <wdf.h>
#include <vhf.h>

extern "C" void *rs_pads_create(void *device);
extern "C" void rs_pads_destroy(void *pads);
extern "C" void rs_pads_attach(void *pads, HANDLE vhf_file, const WCHAR *xbox_ids, ULONG xbox_ids_chars);
extern "C" void rs_pads_detach(void *pads);
extern "C" void rs_pads_file_closed(void *pads, UINT_PTR file);
extern "C" NTSTATUS rs_pads_control(void *pads, UINT_PTR file, ULONG code,
    const BYTE *input, size_t input_size, BYTE *output, size_t output_size, size_t *written);
extern "C" ULONG rs_pads_take_feedback(void *pads, UINT_PTR file, BYTE *output, size_t output_size);

static const GUID control_interface = {0x1d5d2e82, 0xe546, 0x47b6, {0xae, 0xc9, 0x45, 0xf9, 0x4d, 0x13, 0x5c, 0x9d}};
static constexpr ULONG query_pads = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x910, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG plug_pad = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x911, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG unplug_pad = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x912, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG submit_report = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x913, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static constexpr ULONG wait_feedback = CTL_CODE(FILE_DEVICE_UNKNOWN, 0x914, METHOD_BUFFERED, FILE_READ_ACCESS | FILE_WRITE_ACCESS);
static_assert(query_pads == 0x22e440 && plug_pad == 0x22e444 && unplug_pad == 0x22e448 &&
    submit_report == 0x22e44c && wait_feedback == 0x22e450, "control wire codes");
// The longest request (a 64-byte report and its header) and the feedback reply.
static constexpr size_t max_request = 6 + 64;
static constexpr size_t feedback_request = 4;
static constexpr size_t feedback_bytes = 4 + 64;
static constexpr USHORT protocol_version = 1;

static void trace_message(PCWSTR message, bool failure)
{
    static const GUID provider = {0x95aafe6d, 0xdf50, 0x49f0, {0x82, 0xe1, 0x8b, 0x10, 0x3b, 0xc0, 0x2c, 0x1d}};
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

extern "C" void rs_trace(PCWSTR message, LONG failure)
{
    trace_message(message, failure != 0);
}

// Rust declares VHF_CONFIG itself; this keeps the two layouts honest.
extern "C" size_t rs_vhf_config_size()
{
    return sizeof(VHF_CONFIG);
}

typedef struct {
    void *pads;
    WDFIOTARGET vhf_target;
    BOOLEAN vhf_open;
    // FEEDBACK requests waiting for a game to write an output report.
    WDFQUEUE parked;
    WDFWAITLOCK feedback_lock;
} DeviceContext;
WDF_DECLARE_CONTEXT_TYPE(DeviceContext)

typedef struct {
    // Only the interface itself serves control requests, not a path below it.
    BOOLEAN namespace_root;
} FileContext;
WDF_DECLARE_CONTEXT_TYPE(FileContext)

static EVT_WDF_DRIVER_DEVICE_ADD device_add;
static EVT_WDF_DEVICE_PREPARE_HARDWARE device_prepare_hardware;
static EVT_WDF_DEVICE_RELEASE_HARDWARE device_release_hardware;
static EVT_WDF_OBJECT_CONTEXT_DESTROY device_destroy;
static EVT_WDF_DEVICE_FILE_CREATE control_file_create;
static EVT_WDF_FILE_CLEANUP control_file_cleanup;
static EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL control_request;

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
    pnp.EvtDevicePrepareHardware = device_prepare_hardware;
    pnp.EvtDeviceReleaseHardware = device_release_hardware;
    WdfDeviceInitSetPnpPowerEventCallbacks(init, &pnp);

    WDF_FILEOBJECT_CONFIG files;
    WDF_FILEOBJECT_CONFIG_INIT(&files, control_file_create, WDF_NO_EVENT_CALLBACK, control_file_cleanup);
    WDF_OBJECT_ATTRIBUTES file_attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&file_attributes, FileContext);
    WdfDeviceInitSetFileObjectConfig(init, &files, &file_attributes);

    WDFDEVICE device;
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, DeviceContext);
    attributes.EvtDestroyCallback = device_destroy;
    NTSTATUS status = trace_status(L"WdfDeviceCreate", WdfDeviceCreate(&init, &attributes, &device));
    if (!NT_SUCCESS(status)) return status;
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    context->pads = rs_pads_create(context);

    WDF_OBJECT_ATTRIBUTES children;
    WDF_OBJECT_ATTRIBUTES_INIT(&children);
    children.ParentObject = device;
    status = WdfWaitLockCreate(&children, &context->feedback_lock);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfWaitLockCreate", status);
    status = WdfIoTargetCreate(device, &children, &context->vhf_target);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfIoTargetCreate", status);

    WDF_IO_QUEUE_CONFIG queue;
    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&queue, WdfIoQueueDispatchParallel);
    queue.EvtIoDeviceControl = control_request;
    status = WdfIoQueueCreate(device, &queue, WDF_NO_OBJECT_ATTRIBUTES, WDF_NO_HANDLE);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfIoQueueCreate", status);
    WDF_IO_QUEUE_CONFIG_INIT(&queue, WdfIoQueueDispatchManual);
    status = WdfIoQueueCreate(device, &queue, WDF_NO_OBJECT_ATTRIBUTES, &context->parked);
    if (!NT_SUCCESS(status)) return trace_status(L"WdfIoQueueCreate/Parked", status);

    status = WdfDeviceCreateDeviceInterface(device, &control_interface, nullptr);
    return trace_status(L"WdfDeviceCreateDeviceInterface", status);
}

static void device_destroy(WDFOBJECT device)
{
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    if (context->pads) rs_pads_destroy(context->pads);
}

// The lab can replace the Xbox hardware IDs without a rebuild: REG_MULTI_SZ
// `XboxHardwareIds` in the device's hardware key. Empty when absent.
static ULONG read_xbox_ids(WDFDEVICE device, WCHAR *buffer, ULONG capacity)
{
    WDFKEY key;
    if (!NT_SUCCESS(WdfDeviceOpenRegistryKey(device, PLUGPLAY_REGKEY_DEVICE, KEY_READ, WDF_NO_OBJECT_ATTRIBUTES, &key))) {
        return 0;
    }
    DECLARE_CONST_UNICODE_STRING(name, L"XboxHardwareIds");
    ULONG length = 0, type = 0;
    NTSTATUS status = WdfRegistryQueryValue(key, &name, (capacity - 2) * sizeof(WCHAR), buffer, &length, &type);
    WdfRegistryClose(key);
    if (!NT_SUCCESS(status) || type != REG_MULTI_SZ) return 0;
    ULONG chars = length / sizeof(WCHAR);
    // Terminate the list even when the value was stored without its final nulls.
    buffer[chars] = L'\0';
    buffer[chars + 1] = L'\0';
    return chars + 2;
}

// The local target opens a file on VHF below us; VHF_CONFIG needs that handle.
// It cannot open before PnP starts the device, so this runs here and not in
// device_add.
static NTSTATUS device_prepare_hardware(WDFDEVICE device, WDFCMRESLIST raw, WDFCMRESLIST translated)
{
    UNREFERENCED_PARAMETER(raw);
    UNREFERENCED_PARAMETER(translated);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    if (!context->vhf_open) {
        WDF_IO_TARGET_OPEN_PARAMS open;
        WDF_IO_TARGET_OPEN_PARAMS_INIT_OPEN_BY_FILE(&open, nullptr);
        NTSTATUS status = trace_status(L"WdfIoTargetOpen/VHF", WdfIoTargetOpen(context->vhf_target, &open));
        // A device without VHF still answers QUERY, which reports no free pads.
        if (!NT_SUCCESS(status)) return STATUS_SUCCESS;
        context->vhf_open = TRUE;
    }
    HANDLE file = WdfIoTargetWdmGetTargetFileHandle(context->vhf_target);
    WCHAR ids[512];
    ULONG chars = read_xbox_ids(device, ids, ARRAYSIZE(ids));
    rs_pads_attach(context->pads, file, ids, chars);
    trace_message(chars ? L"Ready, lab Xbox hardware IDs" : L"Ready", false);
    return STATUS_SUCCESS;
}

static NTSTATUS device_release_hardware(WDFDEVICE device, WDFCMRESLIST translated)
{
    UNREFERENCED_PARAMETER(translated);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    // Every VHF child goes before the file it was created on.
    rs_pads_detach(context->pads);
    if (context->vhf_open) {
        WdfIoTargetClose(context->vhf_target);
        context->vhf_open = FALSE;
    }
    return STATUS_SUCCESS;
}

static void control_file_create(WDFDEVICE device, WDFREQUEST request, WDFFILEOBJECT file)
{
    UNREFERENCED_PARAMETER(device);
    if (file) {
        PCUNICODE_STRING name = WdfFileObjectGetFileName(file);
        WdfObjectGet_FileContext(file)->namespace_root = name == nullptr || name->Length == 0;
    }
    WdfRequestComplete(request, STATUS_SUCCESS);
}

static void control_file_cleanup(WDFFILEOBJECT file)
{
    DeviceContext *context = WdfObjectGet_DeviceContext(WdfFileObjectGetDevice(file));
    WdfWaitLockAcquire(context->feedback_lock, nullptr);
    WDFREQUEST parked;
    while (NT_SUCCESS(WdfIoQueueRetrieveRequestByFileObject(context->parked, file, &parked))) {
        WdfRequestComplete(parked, STATUS_CANCELLED);
    }
    WdfWaitLockRelease(context->feedback_lock);
    rs_pads_file_closed(context->pads, reinterpret_cast<UINT_PTR>(file));
}

// Complete `request` with the next output report for `file`, or say there is none.
static bool answer_feedback(DeviceContext *context, WDFREQUEST request, UINT_PTR file)
{
    PVOID output;
    if (!NT_SUCCESS(WdfRequestRetrieveOutputBuffer(request, feedback_bytes, &output, nullptr))) {
        WdfRequestComplete(request, STATUS_BUFFER_TOO_SMALL);
        return true;
    }
    if (!rs_pads_take_feedback(context->pads, file, static_cast<BYTE *>(output), feedback_bytes)) return false;
    WdfRequestCompleteWithInformation(request, STATUS_SUCCESS, feedback_bytes);
    return true;
}

// Rust calls this after queueing an output report for `file`.
extern "C" void rs_feedback_ready(void *device, UINT_PTR file)
{
    auto context = static_cast<DeviceContext *>(device);
    WdfWaitLockAcquire(context->feedback_lock, nullptr);
    WDFREQUEST request;
    if (NT_SUCCESS(WdfIoQueueRetrieveRequestByFileObject(context->parked, reinterpret_cast<WDFFILEOBJECT>(file), &request)) &&
        !answer_feedback(context, request, file)) {
        WdfRequestRequeue(request);
    }
    WdfWaitLockRelease(context->feedback_lock);
}

static void control_request(WDFQUEUE queue, WDFREQUEST request, size_t output_length, size_t input_length, ULONG code)
{
    WDFDEVICE device = WdfIoQueueGetDevice(queue);
    DeviceContext *context = WdfObjectGet_DeviceContext(device);
    WDFFILEOBJECT file = WdfRequestGetFileObject(request);
    if (!file || !WdfObjectGet_FileContext(file)->namespace_root ||
        WdfRequestGetRequestorMode(request) != UserMode || WdfRequestIsFromUserModeDriver(request)) {
        WdfRequestComplete(request, STATUS_ACCESS_DENIED);
        return;
    }
    if (input_length == 0 || input_length > max_request) {
        WdfRequestComplete(request, STATUS_INVALID_PARAMETER);
        return;
    }
    PVOID input;
    NTSTATUS status = WdfRequestRetrieveInputBuffer(request, input_length, &input, nullptr);
    if (!NT_SUCCESS(status)) {
        WdfRequestComplete(request, status);
        return;
    }
    auto identity = reinterpret_cast<UINT_PTR>(file);
    if (code == wait_feedback) {
        USHORT version = input_length >= sizeof(USHORT) ? *static_cast<const USHORT *>(input) : 0;
        if (input_length != feedback_request || version != protocol_version || output_length < feedback_bytes) {
            WdfRequestComplete(request, output_length < feedback_bytes ? STATUS_BUFFER_TOO_SMALL : STATUS_INVALID_PARAMETER);
            return;
        }
        WdfWaitLockAcquire(context->feedback_lock, nullptr);
        if (!answer_feedback(context, request, identity)) {
            status = WdfRequestForwardToIoQueue(request, context->parked);
            if (!NT_SUCCESS(status)) WdfRequestComplete(request, status);
        }
        WdfWaitLockRelease(context->feedback_lock);
        return;
    }
    // METHOD_BUFFERED can alias input and output.
    BYTE copy[max_request];
    CopyMemory(copy, input, input_length);
    PVOID output = nullptr;
    if (output_length) {
        status = WdfRequestRetrieveOutputBuffer(request, output_length, &output, nullptr);
        if (!NT_SUCCESS(status)) {
            WdfRequestComplete(request, status);
            return;
        }
    }
    size_t written = 0;
    status = rs_pads_control(context->pads, identity, code, copy, input_length,
        static_cast<BYTE *>(output), output_length, &written);
    WdfRequestCompleteWithInformation(request, status, NT_SUCCESS(status) ? written : 0);
}
