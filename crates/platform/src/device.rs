//! 设备丢失恢复策略（契约 §4.3：设备丢失→仅重建渲染资源，永不触碰网络层）。
//! 状态机为纯逻辑，可注入测试；Win32 层把 HRESULT 传进来决定动作。

pub const DXGI_ERROR_DEVICE_REMOVED: i32 = 0x887A_0005u32 as i32;
pub const DXGI_ERROR_DEVICE_RESET: i32 = 0x887A_0007u32 as i32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GfxState {
    /// 正常渲染。
    Ready,
    /// 已检测到丢失，等待重建渲染资源。
    NeedsRebuild,
    /// 重建连续失败超过上限，上层应提示并退出渲染（不崩溃、不动网络）。
    Fatal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Continue,
    RebuildResources,
    Abort,
}

pub fn is_device_lost(hr: i32) -> bool {
    hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET
}

/// 连续失败上限：重建后再连丢 3 次才判 Fatal（驱动抖动容错）。
const MAX_CONSECUTIVE: u32 = 3;

#[derive(Debug)]
pub struct GfxMonitor {
    state: GfxState,
    consecutive: u32,
}

impl GfxMonitor {
    pub fn new() -> Self {
        GfxMonitor {
            state: GfxState::Ready,
            consecutive: 0,
        }
    }

    pub fn state(&self) -> GfxState {
        self.state
    }

    /// 报告一次帧渲染/Present 的结果 HRESULT。
    pub fn report(&mut self, hr: i32) -> Action {
        match self.state {
            GfxState::Fatal => Action::Abort,
            GfxState::Ready => {
                if is_device_lost(hr) {
                    self.state = GfxState::NeedsRebuild;
                    self.consecutive += 1;
                    Action::RebuildResources
                } else {
                    self.consecutive = 0;
                    Action::Continue
                }
            }
            GfxState::NeedsRebuild => {
                if is_device_lost(hr) {
                    self.consecutive += 1;
                    if self.consecutive >= MAX_CONSECUTIVE {
                        self.state = GfxState::Fatal;
                        Action::Abort
                    } else {
                        Action::RebuildResources
                    }
                } else {
                    self.state = GfxState::Ready;
                    self.consecutive = 0;
                    Action::Continue
                }
            }
        }
    }

    /// 重建成功回调。
    pub fn rebuild_done(&mut self) {
        self.state = GfxState::Ready;
        self.consecutive = 0;
    }
}

impl Default for GfxMonitor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: i32 = 0; // S_OK

    #[test]
    fn lost_then_recover() {
        let mut m = GfxMonitor::new();
        assert_eq!(m.report(DXGI_ERROR_DEVICE_REMOVED), Action::RebuildResources);
        assert_eq!(m.state(), GfxState::NeedsRebuild);
        m.rebuild_done();
        assert_eq!(m.state(), GfxState::Ready);
        assert_eq!(m.report(OK), Action::Continue);
    }

    #[test]
    fn injection_flapping_survives() {
        // 驱动抖动：丢失→重建成功→再丢失→重建成功，不应 Fatal
        let mut m = GfxMonitor::new();
        for _ in 0..3 {
            assert_eq!(m.report(DXGI_ERROR_DEVICE_RESET), Action::RebuildResources);
            m.rebuild_done();
            assert_eq!(m.report(OK), Action::Continue);
        }
        assert_eq!(m.state(), GfxState::Ready);
    }

    #[test]
    fn repeated_failure_escalates_to_fatal() {
        let mut m = GfxMonitor::new();
        assert_eq!(m.report(DXGI_ERROR_DEVICE_REMOVED), Action::RebuildResources);
        // 不 rebuild_done，连续再丢
        assert_eq!(m.report(DXGI_ERROR_DEVICE_REMOVED), Action::RebuildResources);
        assert_eq!(m.report(DXGI_ERROR_DEVICE_REMOVED), Action::Abort);
        assert_eq!(m.state(), GfxState::Fatal);
        assert_eq!(m.report(OK), Action::Abort, "Fatal 后一律 Abort");
    }

    #[test]
    fn non_lost_errors_are_ignored() {
        let mut m = GfxMonitor::new();
        // E_FAIL 等普通错误不触发重建
        assert_eq!(m.report(0x8000_4005u32 as i32), Action::Continue);
        assert_eq!(m.state(), GfxState::Ready);
    }

    #[test]
    fn hr_constants_match_dxgi() {
        assert_eq!(DXGI_ERROR_DEVICE_REMOVED as u32, 0x887A_0005);
        assert_eq!(DXGI_ERROR_DEVICE_RESET as u32, 0x887A_0007);
    }
}