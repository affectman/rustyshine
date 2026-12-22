//! The service control manager: creating, configuring, starting, stopping and
//! deleting the Rustyshine services.
#![expect(
    clippy::undocumented_unsafe_blocks,
    reason = "written before SAFETY comments were required"
)]
use super::*;

pub(super) struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}
/// A standard user may only connect and query. Ask for more only to change services,
/// or the owner's unelevated setup is denied and cannot see the running broker.
pub(super) fn manager(access: u32) -> Result<Sc> {
    let m = unsafe { OpenSCManagerW(null(), null(), access) };
    ensure!(!m.is_null(), "{}", last_error("Windows service manager"));
    Ok(Sc(m))
}
pub(super) fn open(name: &str) -> Result<Option<Sc>> {
    open_with(name, SC_MANAGER_ALL_ACCESS, SERVICE_ALL_ACCESS)
}
pub(super) fn query(name: &str) -> Result<Option<Sc>> {
    open_with(
        name,
        SC_MANAGER_CONNECT,
        SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
    )
}
pub(super) fn open_with(name: &str, manager_access: u32, access: u32) -> Result<Option<Sc>> {
    let m = manager(manager_access)?;
    let s = unsafe { OpenServiceW(m.0, wide(name).as_ptr(), access) };
    if s.is_null() {
        let code = unsafe { GetLastError() };
        if code == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(None);
        }
        bail!("Service {name}: code {code}");
    }
    Ok(Some(Sc(s)))
}
pub(in crate::platform::windows::setup) struct ServiceSpec<'a> {
    pub name: &'a str,
    pub display: &'a str,
    pub command: &'a str,
    pub account: Option<&'a str>,
    pub depends_on: Option<&'a str>,
}
pub(in crate::platform::windows::setup) fn service_exists(name: &str) -> Result<bool> {
    Ok(query(name)?.is_some())
}
pub(in crate::platform::windows::setup) fn create_service(spec: &ServiceSpec) -> Result<()> {
    let m = manager(SC_MANAGER_ALL_ACCESS)?;
    let deps = spec.depends_on.map(|d| {
        let mut w: Vec<u16> = d.encode_utf16().collect();
        w.extend([0, 0]);
        w
    });
    let account = spec.account.map(wide);
    let s = unsafe {
        CreateServiceW(
            m.0,
            wide(spec.name).as_ptr(),
            wide(spec.display).as_ptr(),
            SERVICE_ALL_ACCESS,
            SERVICE_WIN32_OWN_PROCESS,
            SERVICE_AUTO_START,
            SERVICE_ERROR_NORMAL,
            wide(spec.command).as_ptr(),
            null(),
            null_mut(),
            deps.as_ref().map_or(null(), |d| d.as_ptr()),
            account.as_ref().map_or(null(), |a| a.as_ptr()),
            null(),
        )
    };
    ensure!(
        !s.is_null(),
        "{}",
        last_error(&format!("Registering service {}", spec.name))
    );
    drop(Sc(s));
    Ok(())
}
/// SCM restarts the service after 2, 5 and 30 seconds, also when it stops with an
/// error code. Release builds abort on panic.
pub(in crate::platform::windows::setup) fn set_recovery(name: &str) -> Result<()> {
    let s = open(name)?.with_context(|| format!("No service {name}"))?;
    let mut actions = [2000, 5000, 30000].map(|delay| SC_ACTION {
        Type: SC_ACTION_RESTART,
        Delay: delay,
    });
    let mut failure = SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86400,
        lpRebootMsg: null_mut(),
        lpCommand: null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    let mut flag = SERVICE_FAILURE_ACTIONS_FLAG {
        fFailureActionsOnNonCrashFailures: 1,
    };
    unsafe {
        if ChangeServiceConfig2W(
            s.0,
            SERVICE_CONFIG_FAILURE_ACTIONS,
            (&mut failure as *mut SERVICE_FAILURE_ACTIONSW).cast(),
        ) == 0
            || ChangeServiceConfig2W(
                s.0,
                SERVICE_CONFIG_FAILURE_ACTIONS_FLAG,
                (&mut flag as *mut SERVICE_FAILURE_ACTIONS_FLAG).cast(),
            ) == 0
        {
            return Err(last_error(&format!("Restarting service {name}")));
        }
    }
    Ok(())
}
/// Limit the service to the listed privileges, like `sc privs`.
pub(in crate::platform::windows::setup) fn set_privileges(
    name: &str,
    privileges: &[&str],
) -> Result<()> {
    let s = open(name)?.with_context(|| format!("No service {name}"))?;
    let mut list: Vec<u16> = privileges
        .iter()
        .flat_map(|p| p.encode_utf16().chain([0]))
        .collect();
    list.push(0);
    let mut info = SERVICE_REQUIRED_PRIVILEGES_INFOW {
        pmszRequiredPrivileges: list.as_mut_ptr(),
    };
    if unsafe {
        ChangeServiceConfig2W(
            s.0,
            SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
            (&mut info as *mut SERVICE_REQUIRED_PRIVILEGES_INFOW).cast(),
        )
    } == 0
    {
        return Err(last_error(&format!("Privileges of service {name}")));
    }
    Ok(())
}
/// Read the configuration of a service, or None when it is not installed.
fn config<T>(name: &str, read: impl FnOnce(&QUERY_SERVICE_CONFIGW) -> T) -> Result<Option<T>> {
    let Some(s) = query(name)? else {
        return Ok(None);
    };
    unsafe {
        let mut needed = 0;
        QueryServiceConfigW(s.0, null_mut(), 0, &mut needed);
        let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
        if QueryServiceConfigW(s.0, buf.as_mut_ptr().cast(), needed, &mut needed) == 0 {
            return Err(last_error(&format!("Settings of service {name}")));
        }
        Ok(Some(read(&*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>())))
    }
}
/// The registered command line of a service.
pub(in crate::platform::windows::setup) fn service_command(name: &str) -> Result<Option<String>> {
    // SAFETY: the configuration buffer outlives the read of its string.
    config(name, |c| unsafe { pwstr(c.lpBinaryPathName) })
}
/// Whether a service starts with Windows, or None when it is not installed.
pub(in crate::platform::windows::setup) fn starts_automatically(
    name: &str,
) -> Result<Option<bool>> {
    config(name, |c| c.dwStartType == SERVICE_AUTO_START)
}
/// Start a service with Windows or only on request. The broker does this as SYSTEM.
pub(in crate::platform::windows::setup) fn set_automatic_start(
    name: &str,
    automatic: bool,
) -> Result<()> {
    let s = open_with(name, SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG)?
        .with_context(|| format!("No service {name}"))?;
    let start = if automatic {
        SERVICE_AUTO_START
    } else {
        SERVICE_DEMAND_START
    };
    if unsafe {
        ChangeServiceConfigW(
            s.0,
            SERVICE_NO_CHANGE,
            start,
            SERVICE_NO_CHANGE,
            null(),
            null(),
            null_mut(),
            null(),
            null(),
            null(),
            null(),
        )
    } == 0
    {
        return Err(last_error(&format!("Start type of service {name}")));
    }
    Ok(())
}
/// The rights on a Rustyshine service: what Windows gives a new service, and the
/// owner may also start and stop it, so the Start menu and the tray need no UAC.
pub(in crate::platform::windows::setup) fn service_sddl(owner: &str) -> Result<String> {
    ensure!(
        owner.starts_with("S-1-")
            && owner
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'-' || b == b'S'),
        "Not a SID: {owner}"
    );
    Ok(format!(
        "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)\
         (A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)(A;;CCLCSWRPWPLORC;;;{owner})"
    ))
}
pub(in crate::platform::windows::setup) fn let_owner_control(
    name: &str,
    owner: &str,
) -> Result<()> {
    let s = open(name)?.with_context(|| format!("No service {name}"))?;
    let sddl = wide(service_sddl(owner)?);
    unsafe {
        let mut sd = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(last_error("Service security descriptor"));
        }
        let _free = LocalGuard(sd);
        if SetServiceObjectSecurity(s.0, DACL_SECURITY_INFORMATION, sd) == 0 {
            return Err(last_error(&format!("Rights on service {name}")));
        }
    }
    Ok(())
}
/// Start a service with only the rights the owner has on it.
pub(in crate::platform::windows::setup) fn start_as_owner(
    name: &str,
    timeout: Duration,
) -> Result<()> {
    let s = open_with(
        name,
        SC_MANAGER_CONNECT,
        SERVICE_START | SERVICE_QUERY_STATUS,
    )?
    .with_context(|| format!("No service {name}"))?;
    let start = Instant::now();
    while state(&s)?.0 == SERVICE_STOP_PENDING {
        ensure!(
            start.elapsed() < timeout,
            "Service {name} is still stopping"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    if !matches!(state(&s)?.0, SERVICE_START_PENDING | SERVICE_RUNNING)
        && unsafe { StartServiceW(s.0, 0, null()) } == 0
        && unsafe { GetLastError() } != ERROR_SERVICE_ALREADY_RUNNING
    {
        return Err(last_error(&format!("Starting service {name}")));
    }
    while state(&s)?.0 != SERVICE_RUNNING {
        ensure!(start.elapsed() < timeout, "Service {name} did not start");
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
/// Stop a service with only the rights the owner has on it. Without a timeout the
/// request is sent and not waited for.
pub(in crate::platform::windows::setup) fn stop_as_owner(
    name: &str,
    timeout: Option<Duration>,
) -> Result<()> {
    let Some(s) = open_with(
        name,
        SC_MANAGER_CONNECT,
        SERVICE_STOP | SERVICE_QUERY_STATUS,
    )?
    else {
        return Ok(());
    };
    if !matches!(state(&s)?.0, SERVICE_STOPPED | SERVICE_STOP_PENDING) {
        let mut status = SERVICE_STATUS::default();
        if unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
            let error = last_error(&format!("Stopping service {name}"));
            if !matches!(state(&s)?.0, SERVICE_STOP_PENDING | SERVICE_STOPPED) {
                return Err(error);
            }
        }
    }
    let Some(timeout) = timeout else {
        return Ok(());
    };
    let start = Instant::now();
    while state(&s)?.0 != SERVICE_STOPPED {
        ensure!(start.elapsed() < timeout, "Service {name} did not stop");
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
pub(super) unsafe fn pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }
}
pub(super) fn state(s: &Sc) -> Result<(u32, u32)> {
    unsafe {
        let mut status = SERVICE_STATUS_PROCESS::default();
        let mut size = 0;
        if QueryServiceStatusEx(
            s.0,
            SC_STATUS_PROCESS_INFO,
            (&mut status as *mut SERVICE_STATUS_PROCESS).cast(),
            size_of_val(&status) as u32,
            &mut size,
        ) == 0
        {
            return Err(last_error("Service state"));
        }
        Ok((status.dwCurrentState, status.dwProcessId))
    }
}
/// The current state and process id of a service, or None when it is not installed.
/// The state of a service and the ID of its process, or None when it is not installed.
pub(in crate::platform::windows) fn service_state(name: &str) -> Result<Option<(u32, u32)>> {
    query(name)?.map(|s| state(&s)).transpose()
}
/// Check the server half of this connection against the SCM's network service PID.
pub(in crate::platform::windows::setup) fn verify_tcp_peer(
    server: SocketAddr,
    client: SocketAddr,
    pid: u32,
) -> Result<()> {
    use windows_sys::Win32::{
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
            TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
    };
    let family = u32::from(if server.is_ipv4() { AF_INET } else { AF_INET6 });
    let mut size = 0;
    let read = |buffer, size| {
        // SAFETY: the caller supplies a null pointer for sizing or a buffer of
        // the given byte length containing initialized, aligned u32 words.
        unsafe { GetExtendedTcpTable(buffer, size, 0, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) }
    };
    let _ = read(null_mut(), &mut size);
    // Keep allocation and retries bounded if connections are changing rapidly.
    let mut table = Vec::new();
    for _ in 0..3 {
        ensure!(
            (4..=16 * 1024 * 1024).contains(&size),
            "Invalid Windows TCP table size"
        );
        table.resize((size as usize).div_ceil(4), 0u32);
        match read(table.as_mut_ptr().cast(), &mut size) {
            ERROR_SUCCESS => break,
            ERROR_INSUFFICIENT_BUFFER => table.clear(),
            code => bail!("Reading Windows TCP ownership table: error {code}"),
        }
    }
    let (&count, data) = table
        .split_first()
        .context("Windows TCP table is unavailable")?;
    let port = |raw: u32| u16::from_be(raw as u16);
    let owned = match (server, client) {
        (SocketAddr::V4(server), SocketAddr::V4(client)) => {
            // SAFETY: rows are C structs of integers initialized by Windows.
            let (_, rows, _) = unsafe { data.align_to::<MIB_TCPROW_OWNER_PID>() };
            rows.get(..count as usize)
                .context("Truncated IPv4 connection table")?
                .iter()
                .any(|r| {
                    r.dwOwningPid == pid
                        && r.dwLocalAddr.to_ne_bytes() == server.ip().octets()
                        && r.dwRemoteAddr.to_ne_bytes() == client.ip().octets()
                        && port(r.dwLocalPort) == server.port()
                        && port(r.dwRemotePort) == client.port()
                })
        }
        (SocketAddr::V6(server), SocketAddr::V6(client)) => {
            // SAFETY: rows are C structs of integers and byte arrays initialized by Windows.
            let (_, rows, _) = unsafe { data.align_to::<MIB_TCP6ROW_OWNER_PID>() };
            rows.get(..count as usize)
                .context("Truncated IPv6 connection table")?
                .iter()
                .any(|r| {
                    r.dwOwningPid == pid
                        && r.ucLocalAddr == server.ip().octets()
                        && r.ucRemoteAddr == client.ip().octets()
                        && u32::from_be(r.dwLocalScopeId) == server.scope_id()
                        && u32::from_be(r.dwRemoteScopeId) == client.scope_id()
                        && port(r.dwLocalPort) == server.port()
                        && port(r.dwRemotePort) == client.port()
                })
        }
        _ => false,
    };
    ensure!(
        owned,
        "GameStream connection does not belong to the Rustyshine network service"
    );
    Ok(())
}
pub(in crate::platform::windows::setup) fn stop_service(
    name: &str,
    timeout: Duration,
) -> Result<()> {
    let Some(s) = open(name)? else {
        return Ok(());
    };
    let start = Instant::now();
    loop {
        match state(&s)?.0 {
            SERVICE_STOPPED => return Ok(()),
            SERVICE_START_PENDING | SERVICE_STOP_PENDING => {}
            // Running, or running again: the request is repeated for as long as it takes.
            _ => {
                let mut status = SERVICE_STATUS::default();
                if unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
                    let error = last_error(&format!("Stopping service {name}"));
                    if !matches!(state(&s)?.0, SERVICE_STOP_PENDING | SERVICE_STOPPED) {
                        return Err(error);
                    }
                }
            }
        }
        ensure!(start.elapsed() < timeout, "Service {name} did not stop");
        std::thread::sleep(Duration::from_millis(200));
    }
}
pub(in crate::platform::windows::setup) fn start_service(
    name: &str,
    timeout: Duration,
) -> Result<()> {
    let s = open(name)?.with_context(|| format!("No service {name}"))?;
    let start = Instant::now();
    while state(&s)?.0 == SERVICE_STOP_PENDING {
        ensure!(
            start.elapsed() < timeout,
            "Service {name} is still stopping"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    if !matches!(state(&s)?.0, SERVICE_START_PENDING | SERVICE_RUNNING)
        && unsafe { StartServiceW(s.0, 0, null()) } == 0
        && unsafe { GetLastError() } != ERROR_SERVICE_ALREADY_RUNNING
    {
        return Err(last_error(&format!("Starting service {name}")));
    }
    while state(&s)?.0 != SERVICE_RUNNING {
        ensure!(start.elapsed() < timeout, "Service {name} did not start");
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
pub(in crate::platform::windows::setup) fn delete_service(name: &str) -> Result<()> {
    stop_service(name, Duration::from_secs(25))?;
    if let Some(s) = open(name)?
        && unsafe { DeleteService(s.0) } == 0
    {
        return Err(last_error(&format!("Removing service {name}")));
    }
    Ok(())
}
