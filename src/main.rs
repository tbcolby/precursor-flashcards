#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

//! Flashcards for Precursor. Deck records, TSV, scheduling and the transfer
//! handshake live in `flashcards-core` (host-tested). This file routes messages;
//! `app.rs` maps keys, saves and draws, and `net.rs` runs the LAN transfers.

mod app;
mod net;

use num_traits::{FromPrimitive, ToPrimitive};
use precursor_appkit::{app as kit, keys, rng, store};

/// xous-names server name. Any unique string; NOT the GAM app name.
const SERVER_NAME: &str = "_Flashcards_";

#[derive(Debug, num_derive::FromPrimitive, num_derive::ToPrimitive)]
pub(crate) enum AppOp {
    Redraw = 0,
    Rawkeys,
    FocusChange,
    BasisChanged,
    /// From a transfer worker: arg1 = transfer id, arg2 = 1 ok / 0 failed, arg3 = bytes or failure code.
    XferDone,
    Quit,
}

fn main() -> ! {
    log_server::init_wait().unwrap();
    log::set_max_level(log::LevelFilter::Info);
    log::info!("flashcards PID is {}", xous::process::id());

    let xns = xous_names::XousNames::new().unwrap();
    let sid = xns.register_name(SERVER_NAME, None).expect("can't register server");

    // GAM app name comes from apps/manifest.json key "flashcards".
    let reg = kit::register(
        &xns,
        sid,
        gam::APP_NAME_FLASHCARDS,
        gam::UxType::Framebuffer,
        kit::Opcodes {
            redraw: AppOp::Redraw.to_u32().unwrap(),
            rawkeys: Some(AppOp::Rawkeys.to_u32().unwrap()),
            focus_change: Some(AppOp::FocusChange.to_u32().unwrap()),
            got_input: None,
        },
    );

    let trng = rng::Trng::new(&xns).expect("can't connect to TRNG");
    // Blocks until the PDDB is mounted instead of calling try_mount() at boot.
    let store = store::Store::open(app::DICT);
    store::watch_bases(xous::connect(sid).unwrap(), AppOp::BasisChanged.to_usize().unwrap());

    // No pump: nothing animates, and no listener exists until the user starts a transfer.
    let self_cid = xous::connect(sid).unwrap();
    let mut app = app::App::new(reg.screen.buffered(), store, trng, self_cid, AppOp::XferDone.to_usize().unwrap());
    let mut foreground = true;

    loop {
        let msg = xous::receive_message(sid).unwrap();
        match FromPrimitive::from_usize(msg.body.id()) {
            Some(AppOp::Redraw) => {
                // GAM asks when something else has been on the screen.
                app.screen().invalidate();
                app.draw();
            }
            Some(AppOp::Rawkeys) => xous::msg_scalar_unpack!(msg, k1, k2, k3, k4, {
                for key in keys::decode_rawkeys([k1, k2, k3, k4]) {
                    if app.on_key(key) == app::Action::Leave {
                        app.leaving();
                        kit::leave(app.screen());
                    }
                }
                app.draw();
            }),
            Some(AppOp::FocusChange) => xous::msg_scalar_unpack!(msg, code, _, _, _, {
                app.screen().invalidate();
                match kit::focus_state(code) {
                    gam::FocusState::Foreground => {
                        foreground = true;
                        app.on_foreground();
                    }
                    gam::FocusState::Background => {
                        foreground = false;
                        app.save();
                    }
                }
            }),
            Some(AppOp::BasisChanged) => {
                app.reload();
                if foreground {
                    app.draw();
                }
            }
            Some(AppOp::XferDone) => xous::msg_scalar_unpack!(msg, id, ok, value, _, {
                app.transfer_done(id, ok != 0, value);
                if foreground {
                    app.draw();
                }
            }),
            Some(AppOp::Quit) => break,
            None => log::warn!("unknown opcode {:?}", msg.body.id()),
        }
    }
    app.leaving();
    kit::shutdown(&xns, sid)
}
