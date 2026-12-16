use std::sync::atomic::{AtomicUsize, Ordering::Relaxed, Ordering::SeqCst};
use std::time::{Duration, Instant};

use iced::{Font, Size, Task, Theme, application};
use iced_test::Instruction;
use iced_test::emulator::{Emulator, Event, Mode};
use navify::app::{App, Message};

static TASKS: AtomicUsize = AtomicUsize::new(0);

fn count(task: Task<Message>) -> Task<Message> {
    TASKS.fetch_add(1, SeqCst);
    task.chain(Task::future(async { TASKS.fetch_sub(1, SeqCst) }).discard())
}

fn main() {
    unsafe { std::env::set_var("WGPU_BACKEND", "") };
    let fonts = iced_test::renderer::graphics::text::font_system();
    let dir = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts"));
    for entry in dir.expect("font directory").flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "ttf") {
            let bytes = std::fs::read(path).expect("font file");
            fonts.write().expect("font system").load_font(bytes.into());
        }
    }
    let boot = || {
        let (app, task) = App::boot();
        (app, count(task))
    };
    let app = application(boot, |a: &mut App, m| count(a.update(m)), App::view)
        .subscription(App::subscription)
        .style(|_, _| iced::theme::Style {
            background_color: navify::theme::PANEL,
            text_color: iced::Color::WHITE,
        })
        .default_font(Font::with_name("Figtree"));
    let var = |name| std::env::var(name).unwrap_or_default();
    let size = var("NAVIFY_SHOT_SIZE");
    let (width, height) = size.split_once('x').map_or((1280.0, 800.0), |(w, h)| {
        (w.parse().expect("width"), h.parse().expect("height"))
    });
    let mut config = navify::config::Config::load();
    let scale = var("NAVIFY_SHOT_SCALE").parse();
    let scale = scale.unwrap_or(config.settings.zoom);
    config.settings.window = (width, height);
    config.settings.zoom = scale;
    config.save().expect("save the configuration");
    let (tx, mut rx) = iced_test::futures::futures::channel::mpsc::channel(100);
    let size = Size::new(width / scale, height / scale);
    let mut emulator = Emulator::new(tx, &app, Mode::Immediate, size);
    emulator.update(&app, Message::Resize(size.width, size.height));
    let steps = var("NAVIFY_STEPS");
    let mut steps = steps.split(';').map(str::trim).filter(|s| !s.is_empty());
    let wait = Duration::from_secs(var("NAVIFY_SHOT_WAIT").parse().unwrap_or(60));
    let mut end = Instant::now() + wait;
    loop {
        let (done, mut changed) = (TASKS.load(SeqCst) == 0, false);
        while let Ok(event) = rx.try_recv() {
            if let Event::Action(action) = event {
                emulator.perform(&app, action);
                changed = true;
            }
        }
        if changed {
            drop(emulator.view(&app));
            emulator.update(&app, Message::Covers);
        } else if done {
            let Some(step) = steps.next() else { break };
            let key = |combo: &str| Some(Message::Key(combo.into(), false));
            let message = match step {
                "tab" => key("Tab"),
                "shift-tab" => key("Shift+Tab"),
                "up" => key("ArrowUp"),
                "down" => key("ArrowDown"),
                "enter" => key("Enter"),
                "escape" => Some(Message::MenuClose),
                "select-all" => key("C+A"),
                _ => None,
            };
            if let Some(message) = message {
                emulator.update(&app, message);
            } else {
                let words = step.split(['(', ',', ')']).map(str::trim);
                let numbers: Vec<f32> = words.filter_map(|word| word.parse().ok()).collect();
                if let [x, y] = numbers[..] {
                    navify::app::CURSOR.store(navify::app::bits(x, y), Relaxed);
                }
                emulator.run(&app, Instruction::parse(step).expect("step"));
            }
            end = Instant::now() + wait;
        }
        assert!(
            Instant::now() < end,
            "The page did not load in {} s.",
            wait.as_secs()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let shot = emulator.screenshot(&app, &Theme::Dark, scale);
    let name = std::env::var("NAVIFY_SHOT").unwrap_or("shot".into());
    let name = name.replace([':', '/', '|'], "_");
    let path = format!("target/shots/{name}.png");
    let (dim, rgba) = (shot.size, image::ExtendedColorType::Rgba8);
    image::save_buffer(&path, shot.as_ref(), dim.width, dim.height, rgba).expect("save shot");
    eprintln!("wrote {path}");
}
