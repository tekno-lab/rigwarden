//! Load test for one graphics card: a compute shader whose answer must be the same every time (Direct3D 11,
//! part of Windows). A wrong answer or a card that stops responding is what the test is looking for.
use std::time::Instant;

use windows::core::{s, Result};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};

const NUMBERS: u32 = 64 * 1024;
const SHADER: &str = r"
RWStructuredBuffer<uint> answer : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x * 2654435761u + 1u;
    float f = 1.0f;
    for (uint i = 0; i < 2048; i++) {
        x ^= x << 13; x ^= x >> 17; x ^= x << 5;
        f = frac(f * 1.0001f + (x & 255) * 0.003f) + 0.5f;
    }
    answer[id.x] = x ^ asuint(f);
}";

pub struct Load {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    result: ID3D11Buffer,
    copy: ID3D11Buffer,
    reference: Option<u64>,
    dispatches: u32,
    /// The card being tested, in the form the rest of the program uses.
    pub luid: String,
}

// the device and its context are used by the one thread that runs the test
unsafe impl Send for Load {}

pub enum Step {
    Right,
    Wrong,
    Lost,
}

/// The card with this id, or the one with the most memory of its own.
fn adapter(wanted: Option<&str>) -> Result<Option<(IDXGIAdapter1, String)>> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut best: Option<(usize, IDXGIAdapter1, String)> = None;
    for i in 0.. {
        let Ok(card) = (unsafe { factory.EnumAdapters1(i) }) else { break };
        let about = unsafe { card.GetDesc1()? };
        let luid = format!("0x{:08X}_0x{:08X}", about.AdapterLuid.HighPart, about.AdapterLuid.LowPart);
        if wanted.is_some_and(|w| w.eq_ignore_ascii_case(&luid)) {
            return Ok(Some((card, luid)));
        }
        let software = about.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0;
        if wanted.is_none() && !software && best.as_ref().is_none_or(|b| about.DedicatedVideoMemory > b.0) {
            best = Some((about.DedicatedVideoMemory, card, luid));
        }
    }
    Ok(best.map(|b| (b.1, b.2)))
}

fn build(card: &IDXGIAdapter1, luid: String) -> Result<Load> {
    unsafe {
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(card, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
        let (device, context): (ID3D11Device, ID3D11DeviceContext) = (device.unwrap(), context.unwrap());

        let (mut code, mut errors) = (None, None);
        D3DCompile(SHADER.as_ptr() as *const _, SHADER.len(), None, None, None, s!("main"), s!("cs_5_0"), 0, 0, &mut code, Some(&mut errors))?;
        let code = code.unwrap();
        let mut shader = None;
        device.CreateComputeShader(std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()), None, Some(&mut shader))?;

        let mut about = D3D11_BUFFER_DESC {
            ByteWidth: NUMBERS * 4,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_UNORDERED_ACCESS.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
            StructureByteStride: 4,
        };
        let mut result = None;
        device.CreateBuffer(&about, None, Some(&mut result))?;
        let result = result.unwrap();
        let mut view = None;
        device.CreateUnorderedAccessView(&result, None, Some(&mut view))?;
        (about.Usage, about.BindFlags, about.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut copy = None;
        device.CreateBuffer(&about, None, Some(&mut copy))?;

        context.CSSetShader(shader.as_ref(), None);
        context.CSSetUnorderedAccessViews(0, 1, Some(&view), None);
        Ok(Load { device, context, result, copy: copy.unwrap(), reference: None, dispatches: 1, luid })
    }
}

/// Get a card ready. An error here means nothing was tested.
pub fn prepare(wanted: Option<&str>) -> std::result::Result<Load, String> {
    let found = adapter(wanted).map_err(|e| e.message())?.ok_or("That graphics card can't be found.")?;
    build(&found.0, found.1).map_err(|e| format!("That graphics card can't run the test: {}", e.message()))
}

impl Load {
    /// One round of work, checked. Rounds are kept near 50 ms: busy enough to load the card, far below the
    /// 2 s at which Windows resets the driver.
    pub fn step(&mut self) -> Step {
        let started = Instant::now();
        let answer = unsafe {
            for _ in 0..self.dispatches {
                self.context.Dispatch(NUMBERS / 64, 1, 1);
            }
            self.context.CopyResource(&self.copy, &self.result);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self.context.Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() || self.device.GetDeviceRemovedReason().is_err() {
                return Step::Lost;
            }
            let data = std::slice::from_raw_parts(mapped.pData as *const u32, NUMBERS as usize);
            let sum = data.iter().fold(0u64, |h, &v| h.wrapping_mul(1_099_511_628_211) ^ u64::from(v));
            self.context.Unmap(&self.copy, 0);
            sum
        };
        let ms = started.elapsed().as_millis();
        if ms < 40 && self.dispatches < 2000 {
            self.dispatches += 1 + self.dispatches / 4;
        } else if ms > 70 && self.dispatches > 1 {
            self.dispatches = (self.dispatches * 4 / 5).max(1);
        }
        match self.reference.replace(answer) {
            Some(before) if before != answer => {
                self.reference = Some(before); // keep the first answer as the standard
                Step::Wrong
            }
            _ => Step::Right,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_healthy_card_gives_the_same_answer() {
        let mut load = prepare(None).unwrap();
        assert_eq!(load.luid.len(), 21);
        for _ in 0..5 {
            assert!(matches!(load.step(), Step::Right));
        }
    }
}
