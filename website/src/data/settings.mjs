// Language-independent facts about every Rustyshine setting. Pages render them with
// <Setting id="…">, and scripts/check-reference.mjs compares this list with the Rust
// structs, so a new or renamed field fails the docs check until it is documented here.
//
// struct/field   — the Rust struct and field this entry documents (null: not a struct field).
// file           — where the value lives.
// path           — the JSON path inside that file.
// default        — the default as it appears in JSON.
// values         — a range or the accepted values.
// os             — where the setting has an effect; omitted means every host OS.
// mode           — 'simple' (both panel modes), 'manual' (Manual mode only),
//                  'device' (a device profile), 'hidden' (no control in the panel).
// applies        — 'instant', 'next-connection', 'restart' or 'live'.
// section        — the id of the panel's settings section (ui/src/shared/i18n/en.json).
// label          — the id of the control's label; the page shows it in its own language.
// env            — the environment variable that also turns it on.
// code           — where to read the truth.

const windows = ['windows'];

export const settings = [
	// ---------- settings.json: the host ----------
	{
		id: 'display', struct: 'Settings', field: 'display', file: 'settings.json', path: 'display',
		default: '""', mode: 'simple', applies: 'next-connection',
		section: 'common.display_and_audio', label: 'common.physical_monitor', code: 'src/host/settings.rs',
	},
	{
		id: 'audio_output', struct: 'Settings', field: 'audio_output', file: 'settings.json', path: 'audio_output',
		default: '""', mode: 'simple', applies: 'live',
		section: 'common.display_and_audio', label: 'common.audio_source', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.keyboard', struct: 'StreamSettings', field: 'keyboard', file: 'settings.json', path: 'stream.keyboard',
		default: 'true', values: 'true | false', mode: 'simple', applies: 'next-connection',
		section: 'settings.input_and_rights', label: 'common.keyboard', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.mouse', struct: 'StreamSettings', field: 'mouse', file: 'settings.json', path: 'stream.mouse',
		default: 'true', values: 'true | false', mode: 'simple', applies: 'next-connection',
		section: 'settings.input_and_rights', label: 'common.mouse', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.gamepad', struct: 'StreamSettings', field: 'gamepad', file: 'settings.json', path: 'stream.gamepad',
		default: 'true', values: 'true | false', mode: 'simple', applies: 'next-connection',
		section: 'settings.input_and_rights', label: 'common.gamepad', code: 'src/host/settings.rs',
	},
	{
		id: 'session_access', struct: null, field: null, file: 'registry',
		path: 'HKLM\\SOFTWARE\\Rustyshine\\Console\\ApprovedInputOwner',
		default: 'standard', values: 'standard | administrator', os: windows, mode: 'simple', applies: 'next-connection',
		section: 'settings.input_and_rights', label: 'common.remote_input_mode',
		code: 'src/platform/windows/service/native/access.rs',
	},
	{
		id: 'stream.windows_encoder', struct: 'StreamSettings', field: 'windows_encoder', file: 'settings.json',
		path: 'stream.windows_encoder', default: '"auto"', values: '"auto" | "NVENC" | "AMF" | "Quick Sync"',
		os: windows, mode: 'manual', applies: 'next-connection',
		section: 'common.encoding', label: 'stream.gpu', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.linux_encoder', struct: 'StreamSettings', field: 'linux_encoder', file: 'settings.json',
		path: 'stream.linux_encoder', default: '"auto"',
		values: '"auto" | "vah264lpenc" | "vah264enc" | "nvh264enc" | "openh264enc"',
		os: ['linux'], mode: 'manual', applies: 'next-connection',
		section: 'common.encoding', label: 'stream.h_264', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.nvenc.preset', struct: 'NvencOptions', field: 'preset', file: 'settings.json',
		path: 'stream.nvenc.preset', default: 'null', values: 'null (P3) | 1–7', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.encoding', label: 'common.performance_preset',
		code: 'protocol/src/seam/video.rs',
	},
	{
		id: 'nvenc_input', struct: 'Settings', field: 'nvenc_input', file: 'settings.json', path: 'nvenc_input',
		default: '"nv12"', values: '"nv12" | "bgra"', os: windows, mode: 'manual', applies: 'next-connection',
		section: 'common.encoding', label: 'host.nvenc_input_format', code: 'src/host/settings.rs',
	},
	{
		id: 'nvenc_nv12', struct: 'Settings', field: 'nvenc_nv12', file: 'settings.json', path: 'nvenc_nv12',
		default: '"video-processor"', values: '"video-processor" | "async-video-processor" | "shader"',
		os: windows, mode: 'manual', applies: 'next-connection',
		section: 'common.encoding', label: 'host.nv12_preparation', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.nvenc.passes', struct: 'NvencOptions', field: 'passes', file: 'settings.json',
		path: 'stream.nvenc.passes', default: '"auto"', values: '"auto" | "single" | "quarter" | "full"',
		os: windows, mode: 'manual', applies: 'next-connection',
		section: 'common.encoding', label: 'common.encoding_passes', code: 'protocol/src/seam/video.rs',
	},
	{
		id: 'stream.nvenc.spatial_aq', struct: 'NvencOptions', field: 'spatial_aq', file: 'settings.json',
		path: 'stream.nvenc.spatial_aq', default: 'null', values: 'null | true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.encoding', label: 'stream.spatial_aq',
		code: 'protocol/src/seam/video.rs',
	},
	{
		id: 'stream.nvenc.vbv_increase', struct: 'NvencOptions', field: 'vbv_increase', file: 'settings.json',
		path: 'stream.nvenc.vbv_increase', default: '0', values: '0–400', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.encoding', label: 'common.vbv_buffer_increase',
		code: 'protocol/src/seam/video.rs',
	},
	{
		id: 'amf.quality', struct: 'AmfOptions', field: 'quality', file: 'settings.json', path: 'amf.quality',
		default: 'null', values: 'null | "speed" | "balanced" | "quality"', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.encoding', label: 'host.encoder_mode',
		code: 'protocol/src/seam/video.rs',
	},
	{
		id: 'amf.vbaq', struct: 'AmfOptions', field: 'vbaq', file: 'settings.json', path: 'amf.vbaq',
		default: 'null', values: 'null | true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.encoding', label: 'host.adaptive_quantization_vbaq',
		code: 'protocol/src/seam/video.rs',
	},
	{
		id: 'amf_av1', struct: 'Settings', field: 'amf_av1', file: 'settings.json', path: 'amf_av1',
		default: 'false', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.encoding', label: 'host.av1_experimental',
		code: 'src/host/settings.rs',
	},
	{
		id: 'stream.bitrate_limit_mbps', struct: 'StreamSettings', field: 'bitrate_limit_mbps', file: 'settings.json',
		path: 'stream.bitrate_limit_mbps', default: '0', values: '0–250', mode: 'manual', applies: 'next-connection',
		section: 'common.connection_quality', label: 'common.video_bitrate_limit_mbps', code: 'src/host/settings.rs',
	},
	{
		id: 'stream.fec_percent', struct: 'StreamSettings', field: 'fec_percent', file: 'settings.json',
		path: 'stream.fec_percent', default: '20', values: '0–100', mode: 'manual', applies: 'next-connection',
		section: 'common.connection_quality', label: 'common.video_redundancy_fec', code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.adaptive_bitrate', struct: 'ExtensionSettings', field: 'adaptive_bitrate', file: 'settings.json',
		path: 'extensions.adaptive_bitrate', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.rustylight_features', label: 'common.adaptive_bitrate',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.clipboard', struct: 'ExtensionSettings', field: 'clipboard', file: 'settings.json',
		path: 'extensions.clipboard', default: 'false', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.rustylight_features', label: 'common.shared_clipboard',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.latency_probe', struct: 'ExtensionSettings', field: 'latency_probe', file: 'settings.json',
		path: 'extensions.latency_probe', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.rustylight_features', label: 'common.latency_measurement',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.session_takeover', struct: 'ExtensionSettings', field: 'session_takeover', file: 'settings.json',
		path: 'extensions.session_takeover', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.rustylight_features', label: 'common.move_sessions_between_devices',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.display_select', struct: 'ExtensionSettings', field: 'display_select', file: 'settings.json',
		path: 'extensions.display_select', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.rustylight_features', label: 'common.display_selection_from_client',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.remote_restart', struct: 'ExtensionSettings', field: 'remote_restart', file: 'settings.json',
		path: 'extensions.remote_restart', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'instant', section: 'common.rustylight_features', label: 'common.restart_pc_from_client',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.remote_sleep', struct: 'ExtensionSettings', field: 'remote_sleep', file: 'settings.json',
		path: 'extensions.remote_sleep', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'instant', section: 'common.rustylight_features', label: 'common.sleep_pc_from_client',
		code: 'src/host/settings.rs',
	},
	{
		id: 'extensions.microphone_output', struct: 'ExtensionSettings', field: 'microphone_output', file: 'settings.json',
		path: 'extensions.microphone_output', default: '""', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.rustylight_features', label: 'common.client_microphone',
		code: 'src/host/settings.rs',
	},
	{
		id: 'onboarding_done', struct: 'Settings', field: 'onboarding_done', file: 'settings.json', path: 'onboarding_done',
		default: 'null', values: 'null | true | false', mode: 'hidden', applies: 'instant', code: 'src/host/startup.rs',
	},
	{
		id: 'no_update_check', struct: 'Settings', field: 'no_update_check', file: 'settings.json', path: 'no_update_check',
		default: 'false', values: 'true | false', mode: 'simple', applies: 'instant',
		label: 'common.check_once_day_whether_new_version', code: 'src/host/updates.rs',
	},

	// ---------- settings.json: experiments ----------
	{
		id: 'experiments.reference_invalidation', struct: 'ExperimentSettings', field: 'reference_invalidation',
		file: 'settings.json', path: 'experiments.reference_invalidation', default: 'true', values: 'true | false',
		os: windows, mode: 'manual', applies: 'next-connection', section: 'common.experiments',
		label: 'experiments.reference_frame_invalidation_rfi', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.video_pacing', struct: 'ExperimentSettings', field: 'video_pacing', file: 'settings.json',
		path: 'experiments.video_pacing', default: 'false', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.video_send_pacing',
		env: 'RUSTYSHINE_VIDEO_PACING', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.fused_cursor', struct: 'ExperimentSettings', field: 'fused_cursor', file: 'settings.json',
		path: 'experiments.fused_cursor', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.cursor_in_nv12_shader',
		env: 'RUSTYSHINE_NV12_FUSED_CURSOR', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.realtime_threads', struct: 'ExperimentSettings', field: 'realtime_threads', file: 'settings.json',
		path: 'experiments.realtime_threads', default: 'false', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.stream_thread_priority',
		env: 'RUSTYSHINE_REALTIME_THREADS', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.segmented_send', struct: 'ExperimentSettings', field: 'segmented_send', file: 'settings.json',
		path: 'experiments.segmented_send', default: 'true', values: 'true | false', os: ['windows', 'linux'],
		mode: 'manual', applies: 'next-connection', section: 'common.experiments', label: 'experiments.batched_video_sending',
		env: 'RUSTYSHINE_VIDEO_SEGMENTED', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.present_phase', struct: 'ExperimentSettings', field: 'present_phase', file: 'settings.json',
		path: 'experiments.present_phase', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.capture_on_screen_composition',
		env: 'RUSTYSHINE_PRESENT_PHASE', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.encode_on_arrival', struct: 'ExperimentSettings', field: 'encode_on_arrival', file: 'settings.json',
		path: 'experiments.encode_on_arrival', default: 'false', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.encode_on_frame_arrival',
		env: 'RUSTYSHINE_ENCODE_ON_ARRIVAL', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.traffic_priority', struct: 'ExperimentSettings', field: 'traffic_priority', file: 'settings.json',
		path: 'experiments.traffic_priority', default: 'false', values: 'true | false', mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.stream_traffic_priority',
		env: 'RUSTYSHINE_TRAFFIC_PRIORITY', code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.sign_in_monitor', struct: 'ExperimentSettings', field: 'sign_in_monitor', file: 'settings.json',
		path: 'experiments.sign_in_monitor', default: 'true', values: 'true | false', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.stream_display_on_sign_in_screen',
		code: 'src/host/settings.rs',
	},
	{
		id: 'experiments.gpu_priority', struct: 'ExperimentSettings', field: 'gpu_priority', file: 'settings.json',
		path: 'experiments.gpu_priority', default: 'null', values: 'null | −7…7', os: windows, mode: 'manual',
		applies: 'next-connection', section: 'common.experiments', label: 'experiments.capture_gpu_priority',
		env: 'RUSTYSHINE_NVENC_GPU_PRIORITY', envValue: '<−7…7>', code: 'src/host/settings.rs',
	},

	// ---------- network.json ----------
	{
		id: 'network.bind', struct: 'Network', field: 'bind', file: 'network.json', path: 'confirmed.bind',
		default: '"0.0.0.0"', values: 'IPv4 | IPv6 | "0.0.0.0" | "::"', mode: 'manual', applies: 'restart',
		section: 'common.network', label: 'common.ip_address', code: 'src/host/network.rs',
	},
	{
		id: 'network.base', struct: 'Network', field: 'base', file: 'network.json', path: 'confirmed.base',
		default: '47989', values: '1029–65514', mode: 'manual', applies: 'restart',
		section: 'common.network', label: 'common.base_port', code: 'src/host/network.rs',
	},
	{
		id: 'network.vpn', struct: 'Network', field: 'vpn', file: 'network.json', path: 'confirmed.vpn',
		default: 'null', values: 'null | IPv4', mode: 'manual', applies: 'restart',
		section: 'common.network', label: 'common.vpn_address', code: 'src/host/network.rs',
	},
	{
		id: 'network.direct', struct: 'Network', field: 'direct', file: 'network.json', path: 'confirmed.direct',
		default: 'false', values: 'true | false', mode: 'manual', applies: 'restart',
		section: 'common.network', label: 'common.direct_internet_streaming', code: 'src/host/network.rs',
	},
	{
		id: 'network.upnp', struct: 'Network', field: 'upnp', file: 'network.json', path: 'confirmed.upnp',
		default: 'false', values: 'true | false', mode: 'manual', applies: 'restart',
		section: 'common.network', label: 'network.automatic_port_forwarding_upnp', code: 'src/host/network.rs',
	},

	// ---------- panel-access.json ----------
	{
		id: 'panel.address', struct: null, field: null, file: 'panel-access.json', path: 'address',
		default: 'null', values: 'null | IPv4', mode: 'manual', applies: 'instant',
		section: 'settings.remote_management', label: 'network.panel_network_address', code: 'src/panel/admin.rs',
	},
	{
		id: 'panel.password', struct: null, field: null, file: 'panel-access.json', path: 'salt, hash',
		default: 'null', values: '12–128', mode: 'manual', applies: 'instant',
		section: 'settings.remote_management', label: 'common.owner_password', code: 'src/panel/admin.rs',
	},

	// ---------- devices.json: one profile per paired device ----------
	{
		id: 'device.name', struct: 'DeviceProfile', field: 'name', file: 'devices.json', path: '<id>.name',
		default: '""', values: '≤ 64', mode: 'device', applies: 'instant', label: 'common.device_name',
		code: 'src/host/settings.rs',
	},
	{
		id: 'device.display', struct: 'DeviceProfile', field: 'display', file: 'devices.json', path: '<id>.display',
		default: '""', mode: 'device', applies: 'next-connection', label: 'device_profile.physical_display_for_this_device',
		code: 'src/host/settings.rs',
	},
	{
		id: 'device.virtual_monitor', struct: 'DeviceProfile', field: 'virtual_monitor', file: 'devices.json',
		path: '<id>.virtual_monitor', default: 'false', values: 'true | false', os: windows, mode: 'device',
		applies: 'next-connection', label: 'device_profile.use_virtual_display', code: 'src/host/settings.rs',
	},
	{
		id: 'device.exclusive', struct: 'DeviceProfile', field: 'exclusive', file: 'devices.json', path: '<id>.exclusive',
		default: 'false', values: 'true | false', os: windows, mode: 'device', applies: 'next-connection',
		label: 'device_profile.turn_off_physical_displays', code: 'src/host/settings.rs',
	},
	{
		id: 'device.match_mode', struct: 'DeviceProfile', field: 'match_mode', file: 'devices.json',
		path: '<id>.match_mode', default: 'false', values: 'true | false', os: windows, mode: 'device',
		applies: 'next-connection', label: 'device_profile.match_moonlight_resolution_and_refresh_rate', code: 'src/host/settings.rs',
	},
	{
		id: 'device.desktop_idle', struct: 'DeviceProfile', field: 'desktop_idle', file: 'devices.json',
		path: '<id>.desktop_idle', default: 'false', values: 'true | false', os: windows, mode: 'device',
		applies: 'next-connection', label: 'device_profile.save_bandwidth_and_gpu_power_when', code: 'src/host/settings.rs',
	},
	{
		id: 'device.lock_after_stream', struct: 'DeviceProfile', field: 'lock_after_stream', file: 'devices.json',
		path: '<id>.lock_after_stream', default: 'false', values: 'true | false', os: windows, mode: 'device',
		applies: 'instant', label: 'device_profile.lock_windows_when_this_device_disconnects', code: 'src/host/controller.rs',
	},
	{
		id: 'device.virtual_gamepad', struct: 'DeviceProfile', field: 'virtual_gamepad', file: 'devices.json',
		path: '<id>.virtual_gamepad', default: '"auto"', values: '"auto" | "xbox" | "ds4" | "dualsense"', os: windows,
		mode: 'device', applies: 'next-connection', label: 'device_profile.gamepad_that_games_see', code: 'src/host/settings.rs',
	},
	{
		id: 'device.audio_output', struct: 'DeviceProfile', field: 'audio_output', file: 'devices.json',
		path: '<id>.audio_output', default: 'null', mode: 'device', applies: 'next-connection',
		label: 'common.audio_source', code: 'src/host/settings.rs',
	},
	{
		id: 'device.keyboard', struct: 'DeviceProfile', field: 'keyboard', file: 'devices.json', path: '<id>.keyboard',
		default: 'null', values: 'null | true | false', mode: 'device', applies: 'next-connection', label: 'common.keyboard',
		code: 'src/host/settings.rs',
	},
	{
		id: 'device.mouse', struct: 'DeviceProfile', field: 'mouse', file: 'devices.json', path: '<id>.mouse',
		default: 'null', values: 'null | true | false', mode: 'device', applies: 'next-connection', label: 'common.mouse',
		code: 'src/host/settings.rs',
	},
	{
		id: 'device.gamepad', struct: 'DeviceProfile', field: 'gamepad', file: 'devices.json', path: '<id>.gamepad',
		default: 'null', values: 'null | true | false', mode: 'device', applies: 'next-connection', label: 'common.gamepad',
		code: 'src/host/settings.rs',
	},
	{
		id: 'device.bitrate_limit_mbps', struct: 'DeviceProfile', field: 'bitrate_limit_mbps', file: 'devices.json',
		path: '<id>.bitrate_limit_mbps', default: 'null', values: 'null | 0–250', mode: 'device',
		applies: 'next-connection', label: 'common.video_bitrate_limit_mbps', code: 'src/host/settings.rs',
	},
	{
		id: 'device.fec_percent', struct: 'DeviceProfile', field: 'fec_percent', file: 'devices.json',
		path: '<id>.fec_percent', default: 'null', values: 'null | 0–100', mode: 'device',
		applies: 'next-connection', label: 'common.video_redundancy_fec', code: 'src/host/settings.rs',
	},
	{
		id: 'device.windows_encoder', struct: 'DeviceProfile', field: 'windows_encoder', file: 'devices.json',
		path: '<id>.windows_encoder', default: 'null', values: 'null | "auto" | "NVENC" | "AMF" | "Quick Sync"',
		os: windows, mode: 'device', applies: 'next-connection', label: 'common.encoder', code: 'src/host/settings.rs',
	},
	{
		id: 'device.nvenc', struct: 'DeviceProfile', field: 'nvenc', file: 'devices.json', path: '<id>.nvenc',
		default: 'null', values: 'null | { preset, passes, spatial_aq, vbv_increase }', os: windows, mode: 'device',
		applies: 'next-connection', label: 'device_profile.override_nvenc_options', code: 'src/host/settings.rs',
	},
	{
		id: 'device.nvenc_input', struct: 'DeviceProfile', field: 'nvenc_input', file: 'devices.json',
		path: '<id>.nvenc_input', default: 'null', values: 'null | "nv12" | "bgra"', os: windows, mode: 'device',
		applies: 'next-connection', label: 'host.nvenc_input_format', code: 'src/host/settings.rs',
	},
	{
		id: 'device.nvenc_nv12', struct: 'DeviceProfile', field: 'nvenc_nv12', file: 'devices.json',
		path: '<id>.nvenc_nv12', default: 'null',
		values: 'null | "video-processor" | "async-video-processor" | "shader"', os: windows, mode: 'device',
		applies: 'next-connection', label: 'host.nv12_preparation', code: 'src/host/settings.rs',
	},
	{
		id: 'device.amf', struct: 'DeviceProfile', field: 'amf', file: 'devices.json', path: '<id>.amf',
		default: 'null', values: 'null | { quality, vbaq }', os: windows, mode: 'device',
		applies: 'next-connection', label: 'device_profile.override_amd_amf_options', code: 'src/host/settings.rs',
	},
	{
		id: 'device.adaptive_bitrate', struct: 'DeviceProfile', field: 'adaptive_bitrate', file: 'devices.json',
		path: '<id>.adaptive_bitrate', default: 'null', values: 'null | true | false', os: windows, mode: 'device',
		applies: 'next-connection', label: 'common.adaptive_bitrate', code: 'src/host/settings.rs',
	},
	{
		id: 'device.clipboard', struct: 'DeviceProfile', field: 'clipboard', file: 'devices.json', path: '<id>.clipboard',
		default: 'null', values: 'null | true | false', os: windows, mode: 'device', applies: 'next-connection',
		label: 'common.shared_clipboard', code: 'src/host/settings.rs',
	},
	{
		id: 'device.microphone_output', struct: 'DeviceProfile', field: 'microphone_output', file: 'devices.json',
		path: '<id>.microphone_output', default: 'null', os: windows, mode: 'device', applies: 'next-connection',
		label: 'common.client_microphone', code: 'src/host/settings.rs',
	},
];

// Struct fields this reference deliberately does not give a card of their own, and why.
export const undocumentedFields = {
	'Settings.games': 'the game catalog has its own page, panel/games',
	'Settings.stream': 'a container: its fields are StreamSettings',
	'Settings.extensions': 'a container: its fields are ExtensionSettings',
	'Settings.experiments': 'a container: its fields are ExperimentSettings',
	'StreamSettings.nvenc': 'a container: its fields are NvencOptions',
	'Settings.amf': 'a container: its fields are AmfOptions',
};

// Where each Rust struct lives, for scripts/check-reference.mjs.
export const structSources = {
	Settings: 'src/host/settings.rs',
	StreamSettings: 'src/host/settings.rs',
	ExtensionSettings: 'src/host/settings.rs',
	ExperimentSettings: 'src/host/settings.rs',
	DeviceProfile: 'src/host/settings.rs',
	NvencOptions: 'protocol/src/seam/video.rs',
	AmfOptions: 'protocol/src/seam/video.rs',
	Network: 'src/host/network.rs',
};

export const settingById = Object.fromEntries(settings.map((s) => [s.id, s]));
