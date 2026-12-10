// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) 2026 RS-Key contributors

//! This board's trusted display: Waveshare RP2350-Touch-LCD (ST7789 over
//! PIO serial output, CST328 / CST3530 / CST816D touch over I2C1).

use core::cell::RefCell;

use display_panel::{ColorInversion, ColorOrder};
use embassy_rp::gpio::{Input, Output};
use embassy_rp::i2c::{Blocking as I2cBlocking, I2c};
use embassy_rp::peripherals::I2C0;
use embassy_rp::pwm::{Config as PwmConfig, Pwm};
use embassy_time::{Duration, Instant, block_for};

extern crate alloc;
use alloc::boxed::Box;

use rsk_display::{BL_TOP, TouchPad};
use rsk_rsa::RsaKey;

use crate::flash_storage::FlashStorage;
use crate::handler::FidoRng;

#[path = "display_panel.rs"]
mod display_panel;
use display_panel::Panel;
pub(crate) use display_panel::PioDisplayTx;

pub use rsk_display::{DeviceInfo, DeviceKeys, UI_YIELD_FLOOR_MS, piv_ref_title};

#[cfg(display_tp = "cst816d")]
const CST816D_ADDR: u16 = 0x15;

#[cfg(all(not(display_tp = "cst3530"), not(display_tp = "cst816d")))]
const CST328_ADDR: u16 = 0x1A;

#[cfg(display_tp = "cst3530")]
const CST3530_ADDR: u16 = 0x58;
#[cfg(display_tp = "cst3530")]
const CST3530_DATA_REG: u32 = 0xD007_0000;
#[cfg(display_tp = "cst3530")]
const CST3530_END_READ_REG: u32 = 0xD000_02AB;

pub type Ui = rsk_display::Ui<'static, Panel, Touch, DisplayHooks>;
pub type TouchPresence = rsk_display::TouchPresence<'static, Panel, Touch, DisplayHooks>;
pub type Parked = rsk_display::Parked<'static, FlashStorage, FidoRng>;

pub struct PanelHw {
    pub spi: PioDisplayTx,
    pub cs: Output<'static>,
    pub dc: Output<'static>,
    pub rst: Output<'static>,
    pub bl: Pwm<'static>,
}

pub struct TouchHw {
    pub i2c: I2c<'static, I2C0, I2cBlocking>,
    pub rst: Output<'static>,
}

pub fn backlight_cfg(duty: u16) -> PwmConfig {
    let mut cfg = PwmConfig::default();
    cfg.top = BL_TOP;
    cfg.compare_a = duty.min(BL_TOP);
    cfg.compare_b = duty.min(BL_TOP);
    cfg
}

pub struct Touch {
    i2c: I2c<'static, I2C0, I2cBlocking>,
}

impl Touch {
    #[cfg(all(not(display_tp = "cst3530"), not(display_tp = "cst816d")))]
    fn normal_mode(&mut self) {
        let _ = self.i2c.blocking_write(CST328_ADDR, &[0xD1, 0x09]);
    }

 #[cfg(display_tp = "cst816d")]
 fn read_report(&mut self) -> Option<rsk_ui::Point> {
     let mut buf = [0u8; 5];
     match self.i2c.blocking_write_read(CST816D_ADDR, &[0x02], &mut buf) {
         Ok(()) if buf[0] > 0 => {
             let mut x = (((buf[1] & 0x0F) as u16) << 8) | (buf[2] as u16);
             let mut y = (((buf[3] & 0x0F) as u16) << 8) | (buf[4] as u16);
             if x < rsk_ui::PANEL_W && y < rsk_ui::PANEL_H {
                 // Enlarge top-left title-bar back button hit area for 2-inch screen
                 if x < 75 && (20..75).contains(&y) {
                     x = 24;
                     y = 46;
                 }
                 Some(rsk_ui::Point::new(x, y))
             } else {
                 None
             }
         }
         _ => None,
     }
 }

    #[cfg(all(not(display_tp = "cst3530"), not(display_tp = "cst816d")))]
    fn read_report(&mut self) -> Option<rsk_ui::Point> {
        let mut buf = [0u8; 7];
        let pt = match self
            .i2c
            .blocking_write_read(CST328_ADDR, &[0xD0, 0x00], &mut buf)
        {
            Ok(()) => rsk_ui::touch::parse_cst328(&buf),
            Err(_) => None,
        };
        let _ = self.i2c.blocking_write(CST328_ADDR, &[0xD0, 0x05, 0x00]);
        pt
    }

    #[cfg(display_tp = "cst3530")]
    fn read_report(&mut self) -> Option<rsk_ui::Point> {
        let mut buf = [0u8; 9];
        let pt = match self.i2c.blocking_write_read(
            CST3530_ADDR,
            &CST3530_DATA_REG.to_be_bytes(),
            &mut buf,
        ) {
            Ok(()) => rsk_ui::touch::parse_cst3530(&buf),
            Err(_) => None,
        };
        let _ = self
            .i2c
            .blocking_write(CST3530_ADDR, &CST3530_END_READ_REG.to_be_bytes());
        pt
    }
}

impl TouchPad for Touch {
    fn read(&mut self) -> Option<rsk_ui::Point> {
        self.read_report()
    }
}

pub struct DisplayHooks {
    bl: Pwm<'static>,
    #[allow(dead_code)]
    tp_rst: Output<'static>,
    wake_btn: Option<(Input<'static>, bool)>,
}

impl rsk_display::Hooks for DisplayHooks {
    fn set_backlight(&mut self, duty: u16) {
        self.bl.set_config(&backlight_cfg(duty));
    }

    fn sweep_dead_stack(&mut self) {
        crate::sweep::dead_stack();
    }

    fn wake_pressed(&self) -> bool {
        match &self.wake_btn {
            Some((btn, active_high)) => {
                if *active_high {
                    btn.is_high()
                } else {
                    btn.is_low()
                }
            }
            None => false,
        }
    }

    fn led_status(&self) -> u8 {
        crate::led::status()
    }

    fn set_led_status(&mut self, status: u8) {
        crate::led::set_status(status);
    }

    fn attach_elapsed_ms(&self) -> u64 {
        crate::usb_attach::elapsed_ms()
    }

    fn host_request_pending_after(&self, since: Instant) -> bool {
        crate::worker::host_request_pending_after(since)
    }

    fn host_request_pending(&self) -> bool {
        crate::worker::host_request_pending()
    }

    fn request_reboot(&mut self, bootsel: bool) {
        crate::vendor::request_reboot(bootsel);
    }

    fn reboot_pending(&self) -> bool {
        crate::vendor::reboot_pending()
    }

    fn note_local_piv_changed(&mut self) {
        crate::handler::note_local_piv_changed();
    }

    fn note_local_pin_changed(&mut self) {
        crate::handler::note_local_pin_changed();
    }

    fn note_local_pin_failed(&mut self) {
        crate::handler::note_local_pin_changed();
    }

    fn secure_boot_enabled(&self) -> bool {
        use rsk_rescue::Platform as _;
        crate::rescue_platform::RescuePlatform
            .secure_boot_status()
            .enabled
    }

    fn set_up_pending(&mut self, pending: bool) {
        crate::presence::set_up_pending(pending);
    }

    fn set_cancel_requested(&mut self, requested: bool) {
        crate::presence::set_cancel_requested(requested);
    }

    fn cancel_requested(&self) -> bool {
        crate::presence::cancel_requested()
    }

    fn presence_timeout_ms(&self) -> u32 {
        crate::presence::presence_timeout_ms()
    }

    fn set_presence_timeout_ms(&mut self, ms: u32) {
        crate::presence::set_presence_timeout_ms(ms);
    }

    fn rsa_search_progress(
        &mut self,
        nbits: usize,
        rng: &mut dyn rsk_sdk::Rng,
        on_tick: &mut dyn FnMut(),
    ) -> Option<Box<RsaKey>> {
        crate::core1::run_rsa_search_progress(nbits, rng, on_tick)
    }
}

pub fn build(
    panel: PanelHw,
    touch: TouchHw,
    info: DeviceInfo,
    cells: Parked,
    rng: &'static RefCell<FidoRng>,
    wake_btn: Option<(Input<'static>, bool)>,
) -> Ui {
    let PanelHw {
        spi,
        cs,
        dc,
        rst,
        bl,
    } = panel;
    let TouchHw {
        i2c,
        rst: mut tp_rst,
    } = touch;

    let invert = if crate::BUILD_DISPLAY_INVERT_COLORS {
        ColorInversion::Inverted
    } else {
        ColorInversion::Normal
    };
    let color_order = match crate::BUILD_DISPLAY_COLOR_ORDER {
        1 => ColorOrder::Bgr,
        _ => ColorOrder::Rgb,
    };
    let mut damage_key_bytes = [0u8; 16];
    rsk_sdk::Rng::fill(&mut *rng.borrow_mut(), &mut damage_key_bytes);
    let damage_key = [
        u64::from_le_bytes(damage_key_bytes[..8].try_into().unwrap()),
        u64::from_le_bytes(damage_key_bytes[8..].try_into().unwrap()),
    ];
    let panel = Panel::new(spi, cs, dc, rst, damage_key, invert, color_order);

    tp_rst.set_high();
    block_for(Duration::from_millis(10));
    tp_rst.set_low();
    block_for(Duration::from_millis(10));
    tp_rst.set_high();
    block_for(Duration::from_millis(50));
    let mut touch = Touch { i2c };
    #[cfg(display_tp = "cst816d")]
    {
        let _ = touch.i2c.blocking_write(CST816D_ADDR, &[0xFE, 0xFF]);
    }

    let hooks = DisplayHooks {
        bl,
        tp_rst,
        wake_btn,
    };
    Ui::new(panel, touch, hooks, info, cells)
}

#[embassy_executor::task]
pub async fn status_task(ui: &'static RefCell<Ui>, cells: Parked) {
    rsk_display::status_loop(ui, cells).await;
}
