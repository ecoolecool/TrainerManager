//! 命名管道服务端与客户端（契约 §5：CLI ↔ GUI 实例通信）。
//! - 管道名：`\\.\pipe\TrainerManager_<instance_hash>`（hash8 = sha256(lower(root)) 前 8 字符，
//!   见 core::portable::Portable::instance_hash），同一便携根目录天然共享一个实例。
//! - 消息边界：PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE，一条消息 = 一个 JSON 文档。
//! - 安全属性：SDDL 允许 SYSTEM / Administrators / 交互式用户完整访问 ——
//!   当前用户的普通实例与提权实例都能连接（混合提权场景）。
//! - FILE_FLAG_FIRST_PIPE_INSTANCE：同名单管道已有实例时创建失败，
//!   避免两个 GUI 进程同时抢同一管道名。

use std::mem::size_of;
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    CallNamedPipeW, ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe,
    PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};

/// 每条消息的缓冲上限（JSON 控制报文，64KB 足够）。
const BUF: usize = 64 * 1024;

/// 管道全名（含 `\\.\pipe\` 前缀）。
pub fn pipe_name(instance_hash: &str) -> String {
    format!(r"\\.\pipe\TrainerManager_{instance_hash}")
}

/// 由 SDDL 构造安全属性；失败返回 None（退回默认安全描述符，仅当前会话可用）。
unsafe fn dacl_attributes() -> Option<(SECURITY_ATTRIBUTES, PSECURITY_DESCRIPTOR)> {
    // SYSTEM(SY) / Administrators(BA) / 交互式用户(IU) 全部允许通用访问
    let mut sd: PSECURITY_DESCRIPTOR = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
    ConvertStringSecurityDescriptorToSecurityDescriptorW(
        w!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;IU)"),
        1,
        &mut sd,
        None,
    )
    .ok()?;
    Some((
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        },
        sd,
    ))
}

/// 创建管道实例（0.58 里 CreateNamedPipeW 直接返回 HANDLE，失败是 INVALID_HANDLE_VALUE）。
unsafe fn create_pipe_instance(wide: &[u16], sa: &SECURITY_ATTRIBUTES) -> Result<HANDLE, String> {
    let h = CreateNamedPipeW(
        PCWSTR(wide.as_ptr()),
        PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
        1,
        BUF as u32,
        BUF as u32,
        0,
        Some(sa),
    );
    if h.is_invalid() {
        Err(format!("CreateNamedPipeW: {}", std::io::Error::last_os_error()))
    } else {
        Ok(h)
    }
}

/// 命名管道服务端：一条消息进 → `handle` 处理 → 一条消息出，循环直到进程退出。
pub struct PipeServer {
    name: String,
}

impl PipeServer {
    pub fn new(name: impl Into<String>) -> Self {
        PipeServer { name: name.into() }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// 阻塞服务循环（放到工作线程跑）。首次创建实例失败说明已有同名实例，
    /// 直接返回（Err）；之后每次连接各起一个实例，客户端断开即丢弃。
    /// 返回 Err 仅表示管道不可用，调用方自行决定降级策略。
    pub fn serve(&self, handle: impl Fn(&[u8]) -> Vec<u8>) -> Result<(), String> {
        unsafe {
            // `_sd` 是安全描述符本体，须在 sa 使用期间保持存活（循环结束才释放）
            let (sa, _sd) = match dacl_attributes() {
                Some(v) => v,
                None => (SECURITY_ATTRIBUTES::default(), PSECURITY_DESCRIPTOR(std::ptr::null_mut())),
            };
            let wide: Vec<u16> = self.name.encode_utf16().chain(std::iter::once(0)).collect();

            // 首次创建失败 = 已有同名实例在跑（FIRST_PIPE_INSTANCE 保证互斥）
            let mut pipe = create_pipe_instance(&wide, &sa)?;

            loop {
                // 阻塞等待客户端连接（错误 = 客户端半途断开，继续下一轮）
                if ConnectNamedPipe(pipe, None).is_err() {
                    let _ = DisconnectNamedPipe(pipe);
                    let _ = CloseHandle(pipe);
                    pipe = create_pipe_instance(&wide, &sa)?;
                    continue;
                }

                let mut buf = vec![0u8; BUF];
                let mut got = 0u32;
                let read_ok = ReadFile(pipe, Some(&mut buf), Some(&mut got), None).is_ok();
                if read_ok && got > 0 {
                    let resp = handle(&buf[..got as usize]);
                    let mut written = 0u32;
                    let _ = WriteFile(pipe, Some(&resp[..]), Some(&mut written), None);
                }
                let _ = DisconnectNamedPipe(pipe);
                let _ = CloseHandle(pipe);
                pipe = create_pipe_instance(&wide, &sa)?;
            }
        }
    }
}

/// 客户端：一次性发送请求并同步等待响应（CallNamedPipeW 自带连接+超时）。
/// 错误返回原始 `io::Error`：raw_os_error == 2（ERROR_FILE_NOT_FOUND）表示
/// 没有实例在跑，调用方可据此自动拉起隐藏实例。
pub fn pipe_request(name: &str, req: &[u8], timeout: Duration) -> Result<Vec<u8>, std::io::Error> {
    let mut out = vec![0u8; 4 * BUF];
    let mut read = 0u32;
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let ok = unsafe {
        CallNamedPipeW(
            PCWSTR(wide.as_ptr()),
            Some(req.as_ptr() as *const _),
            req.len() as u32,
            Some(out.as_mut_ptr() as *mut _),
            out.len() as u32,
            &mut read,
            timeout.as_millis().min(u32::MAX as u128) as u32,
        )
    };
    if ok.as_bool() {
        out.truncate(read as usize);
        Ok(out)
    } else {
        // 常见错误：2=无此管道（无实例在跑）、231=忙、109=断管
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_name_prefix() {
        assert_eq!(pipe_name("ab12cd34"), r"\\.\pipe\TrainerManager_ab12cd34");
    }

    /// 起一个回环服务端，客户端发什么收什么（验证消息边界与安全属性不挡本机）。
    #[cfg(windows)]
    #[test]
    fn server_client_roundtrip() {
        let name = format!(r"\\.\pipe\TM_Test_{}", std::process::id());
        let srv = PipeServer::new(name.clone());
        let t = std::thread::spawn(move || srv.serve(|req| req.to_vec()));
        // 等服务端就绪：轮询直到客户端能连上
        let mut resp = None;
        for _ in 0..50 {
            match pipe_request(&name, b"ping", Duration::from_millis(200)) {
                Ok(v) => {
                    resp = Some(v);
                    break;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        let v = resp.expect("回环服务端未响应");
        assert_eq!(v, b"ping");
        // 服务端线程随进程退出即可；这里不显式关闭（阻塞循环）
        drop(t);
    }
}