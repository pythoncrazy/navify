use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

use iced::{Font, Size, Task, Theme, application};
use iced_test::emulator::{Emulator, Event, Mode};
use navify::app::{App, Message};

static TASKS: AtomicUsize = AtomicUsize::new(0);

// A task counts until it sends its last message.
fn count(t: Task<Message>) -> Task<Message> {
    TASKS.fetch_add(1, SeqCst);
    t.chain(Task::future(async { TASKS.fetch_sub(1, SeqCst) }).discard())
}

fn main() {
    // The emulator uses wgpu when it finds an adapter. wgpu decodes the covers
    // on another thread, so the only frame of the emulator does not show them.
    unsafe { std::env::set_var("WGPU_BACKEND", "") };
    let fonts = iced_test::renderer::graphics::text::font_system();
    let dir = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts"));
    for f in dir.expect("font directory").flatten().map(|e| e.path()) {
        if f.extension().is_some_and(|x| x == "ttf") {
            let bytes = std::fs::read(f).expect("font file");
            fonts.write().expect("font system").load_font(bytes.into());
        }
    }
    let boot = || {
        let (app, t) = App::boot();
        (app, count(t))
    };
    let app = application(boot, |a: &mut App, m| count(a.update(m)), App::view)
        .subscription(App::subscription)
        .style(|_, _| iced::theme::Style {
            background_color: navify::theme::PANEL,
            text_color: iced::Color::WHITE,
        })
        .default_font(Font::with_name("Figtree"));
    let var = |k| std::env::var(k).unwrap_or_default();
    let size = var("NAVIFY_SHOT_SIZE");
    let (w, h) = size.split_once('x').map_or((1280.0, 800.0), |(w, h)| {
        (w.parse().expect("width"), h.parse().expect("height"))
    });
    let mut cfg = navify::config::Config::load();
    cfg.settings.window = (w, h);
    cfg.settings.zoom = var("NAVIFY_SHOT_SCALE")
        .parse()
        .unwrap_or(cfg.settings.zoom);
    cfg.save().expect("save the configuration");
    let s = cfg.settings.zoom;
    let (tx, mut rx) = iced_test::futures::futures::channel::mpsc::channel(100);
    let mut emu = Emulator::new(tx, &app, Mode::Immediate, Size::new(w / s, h / s));
    emu.update(&app, Message::Resize(w / s, h / s));
    let steps = var("NAVIFY_STEPS");
    let mut steps = steps.split(';').map(str::trim).filter(|s| !s.is_empty());
    let wait = var("NAVIFY_SHOT_WAIT").parse().unwrap_or(60);
    let mut end = Instant::now() + Duration::from_secs(wait);
    loop {
        let (done, mut changed) = (TASKS.load(SeqCst) == 0, false);
        while let Ok(e) = rx.try_recv() {
            if let Event::Action(a) = e {
                emu.perform(&app, a);
                changed = true;
            }
        }
        if changed {
            drop(emu.view(&app));
            emu.update(&app, Message::Covers);
        } else if done {
            let Some(step) = steps.next() else { break };
            match step {
                "tab" => emu.update(&app, Message::Key("Tab".into(), false)),
                "shift-tab" => emu.update(&app, Message::Key("Shift+Tab".into(), false)),
                "up" => emu.update(&app, Message::Key("ArrowUp".into(), false)),
                "down" => emu.update(&app, Message::Key("ArrowDown".into(), false)),
                "enter" => emu.update(&app, Message::Key("Enter".into(), false)),
                "escape" => emu.update(&app, Message::MenuClose),
                "select-all" => emu.update(&app, Message::Key("C+A".into(), false)),
                _ => {
                    let nums = step.split(['(', ',', ')']).map(str::trim);
                    if let [x, y] = nums.filter_map(|t| t.parse().ok()).collect::<Vec<f32>>()[..] {
                        let at = navify::app::bits(x, y);
                        navify::app::CURSOR.store(at, std::sync::atomic::Ordering::Relaxed);
                    }
                    emu.run(&app, iced_test::Instruction::parse(step).expect("step"));
                }
            }
            end = Instant::now() + Duration::from_secs(wait);
        }
        assert!(Instant::now() < end, "The page did not load in {wait} s.");
        std::thread::sleep(Duration::from_millis(1));
    }
    let shot = emu.screenshot(&app, &Theme::Dark, s);
    let name = std::env::var("NAVIFY_SHOT").unwrap_or("shot".into());
    let name = name.replace([':', '/', '|'], "_");
    let path = format!("target/shots/{name}.png");
    let (dim, rgba) = (shot.size, image::ExtendedColorType::Rgba8);
    image::save_buffer(&path, shot.as_ref(), dim.width, dim.height, rgba).expect("save shot");
    eprintln!("wrote {path}");
}
