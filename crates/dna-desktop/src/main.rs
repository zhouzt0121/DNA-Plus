mod job;
mod settings;

use job::{JobEvent, JobKind, JobRequest};
use settings::{Language, Settings, Theme};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

slint::include_modules!();

fn apply_settings(ui: &AppWindow, settings: &Settings) {
    ui.set_dark(settings.effective_dark());
    ui.set_theme_mode(settings.theme.index());
    ui.set_language(settings.language.index());
    ui.set_settings_output_dir(settings.output_dir.display().to_string().into());
    if let Some(path) = settings::settings_path() {
        ui.set_settings_file_path(path.display().to_string().into());
    }
}

fn persist(ui: &AppWindow, settings: &Rc<RefCell<Settings>>) {
    let snapshot = settings.borrow().clone();
    let language = snapshot.language;
    match snapshot.save() {
        Ok(()) => {
            ui.set_status_text(
                if language == Language::En {
                    "Settings saved".into()
                } else {
                    "设置已保存".into()
                },
            );
        }
        Err(e) => {
            ui.set_status_text(format!("保存设置失败: {e}").into());
        }
    }
    apply_settings(ui, &snapshot);
}

/// Use the typed output, or fall back to `<settings output_dir>/<name>`
/// when the output field is empty.
fn resolve_output(input: &Path, output: &str, kind: JobKind, settings: &Settings) -> PathBuf {
    if !output.trim().is_empty() {
        return PathBuf::from(output);
    }
    job::default_output(input, kind, &settings.output_dir)
}

fn start_job(
    ui: &AppWindow,
    rx_slot: &Rc<RefCell<Option<Receiver<JobEvent>>>>,
    req: JobRequest,
) {
    if ui.get_running() {
        return;
    }
    if let Err(e) = job::validate(&req) {
        ui.set_status_text(format!("参数错误: {e}").into());
        return;
    }

    ui.set_running(true);
    ui.set_progress(0.0);
    ui.set_log_text("".into());
    ui.set_status_text("运行中…".into());

    let (tx, rx) = channel::<JobEvent>();
    *rx_slot.borrow_mut() = Some(rx);

    std::thread::spawn(move || {
        let tx_log = tx.clone();
        let tx_progress = tx.clone();
        let mut log = move |s: String| {
            let _ = tx_log.send(JobEvent::Log(s));
        };
        let mut progress = move |p: u8| {
            let _ = tx_progress.send(JobEvent::Progress(p));
        };
        let result = job::run_job(&req, &mut log, &mut progress);
        let event = match result {
            Ok(()) => JobEvent::Done(Ok("完成".to_string())),
            Err(e) => JobEvent::Done(Err(e.to_string())),
        };
        let _ = tx.send(event);
    });
}

fn main() {
    let ui = AppWindow::new().expect("failed to create AppWindow");
    let settings: Rc<RefCell<Settings>> = Rc::new(RefCell::new(Settings::load()));
    let rx_slot: Rc<RefCell<Option<Receiver<JobEvent>>>> = Rc::new(RefCell::new(None));

    apply_settings(&ui, &settings.borrow().clone());

    // --- Navigation -------------------------------------------------
    {
        let ui_weak = ui.as_weak();
        ui.on_page_changed(move |page| {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_page(page);
            }
        });
    }

    // --- File pickers: 解包 page ------------------------------------
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_input(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let mut dialog = rfd::FileDialog::new().set_title("选择输入镜像");
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            if let Some(path) = dialog.pick_file() {
                if ui.get_output_path().to_string().trim().is_empty() {
                    let out = job::default_output(
                        &path,
                        JobKind::Extract,
                        &settings_clone.borrow().output_dir,
                    );
                    if !out.as_os_str().is_empty() {
                        ui.set_output_path(out.display().to_string().into());
                    }
                }
                ui.set_input_path(path.display().to_string().into());
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_output(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let mut dialog = rfd::FileDialog::new()
                .set_title("选择输出路径")
                .set_file_name("output.img");
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            if let Some(path) = dialog.save_file() {
                ui.set_output_path(path.display().to_string().into());
            }
        });
    }

    // --- File pickers: 打包 page ------------------------------------
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_pack_input(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let mut dialog = rfd::FileDialog::new().set_title("选择输入文件");
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            if let Some(path) = dialog.pick_file() {
                let kind = if ui.get_pack_mode() == 1 {
                    JobKind::Sdat2Img
                } else {
                    JobKind::Img2Simg
                };
                if ui.get_pack_output_path().to_string().trim().is_empty() {
                    let out = job::default_output(
                        &path,
                        kind,
                        &settings_clone.borrow().output_dir,
                    );
                    if !out.as_os_str().is_empty() {
                        ui.set_pack_output_path(out.display().to_string().into());
                    }
                }
                ui.set_pack_input_path(path.display().to_string().into());
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_pack_output(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let file_name = if ui.get_pack_mode() == 1 {
                "system.img"
            } else {
                "output.sparse.img"
            };
            let mut dialog = rfd::FileDialog::new()
                .set_title("选择输出路径")
                .set_file_name(file_name);
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            if let Some(path) = dialog.save_file() {
                ui.set_pack_output_path(path.display().to_string().into());
            }
        });
    }

    // --- File pickers: 工具 page ------------------------------------
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_tool_input(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let mut dialog = rfd::FileDialog::new().set_title("选择输入");
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            // getsize works on a whole directory tree.
            let picked = if ui.get_tool_mode() == 1 {
                dialog.pick_folder()
            } else {
                dialog.pick_file()
            };
            if let Some(path) = picked {
                let kind = match ui.get_tool_mode() {
                    2 => JobKind::Simg2Img,
                    3 => JobKind::Img2Simg,
                    4 => JobKind::Sdat2Img,
                    _ => JobKind::GetType,
                };
                if job::needs_output(kind)
                    && ui.get_tool_output_path().to_string().trim().is_empty()
                {
                    let out = job::default_output(
                        &path,
                        kind,
                        &settings_clone.borrow().output_dir,
                    );
                    if !out.as_os_str().is_empty() {
                        ui.set_tool_output_path(out.display().to_string().into());
                    }
                }
                ui.set_tool_input_path(path.display().to_string().into());
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_tool_output(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let mut dialog = rfd::FileDialog::new()
                .set_title("选择输出路径")
                .set_file_name("output.img");
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            if let Some(path) = dialog.save_file() {
                ui.set_tool_output_path(path.display().to_string().into());
            }
        });
    }

    // --- Settings page ----------------------------------------------
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_pick_settings_output_dir(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let initial = settings_clone.borrow().output_dir.clone();
            let mut dialog = rfd::FileDialog::new().set_title("选择输出目录");
            if initial.is_dir() {
                dialog = dialog.set_directory(initial);
            }
            if let Some(path) = dialog.pick_folder() {
                settings_clone.borrow_mut().output_dir = path;
                persist(&ui, &settings_clone);
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_theme_changed(move |mode| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            settings_clone.borrow_mut().theme = Theme::from_index(mode);
            persist(&ui, &settings_clone);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_language_changed(move |language| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            settings_clone.borrow_mut().language = Language::from_index(language);
            persist(&ui, &settings_clone);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let settings_clone = Rc::clone(&settings);
        ui.on_save_settings(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let dir = ui.get_settings_output_dir().to_string();
            settings_clone.borrow_mut().output_dir = PathBuf::from(dir.trim());
            persist(&ui, &settings_clone);
        });
    }

    // --- Start jobs on background threads ---------------------------
    {
        let ui_weak = ui.as_weak();
        let rx_slot = Rc::clone(&rx_slot);
        let settings_clone = Rc::clone(&settings);
        ui.on_start_job(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let input = PathBuf::from(ui.get_input_path().to_string());
            let snapshot = settings_clone.borrow().clone();
            let output = resolve_output(
                &input,
                &ui.get_output_path().to_string(),
                JobKind::Extract,
                &snapshot,
            );
            let req = JobRequest::new(JobKind::Extract, &input, &output);
            start_job(&ui, &rx_slot, req);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let rx_slot = Rc::clone(&rx_slot);
        let settings_clone = Rc::clone(&settings);
        ui.on_start_pack_job(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let kind = if ui.get_pack_mode() == 1 {
                JobKind::Sdat2Img
            } else {
                JobKind::Img2Simg
            };
            let input = PathBuf::from(ui.get_pack_input_path().to_string());
            let snapshot = settings_clone.borrow().clone();
            let output = resolve_output(
                &input,
                &ui.get_pack_output_path().to_string(),
                kind,
                &snapshot,
            );
            let req = JobRequest::new(kind, &input, &output);
            start_job(&ui, &rx_slot, req);
        });
    }
    {
        let ui_weak = ui.as_weak();
        let rx_slot = Rc::clone(&rx_slot);
        let settings_clone = Rc::clone(&settings);
        ui.on_start_tool_job(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            let kind = match ui.get_tool_mode() {
                0 => JobKind::GetType,
                1 => JobKind::GetSize,
                2 => JobKind::Simg2Img,
                3 => JobKind::Img2Simg,
                4 => JobKind::Sdat2Img,
                _ => JobKind::GetType,
            };
            let input = PathBuf::from(ui.get_tool_input_path().to_string());
            let snapshot = settings_clone.borrow().clone();
            let output = resolve_output(
                &input,
                &ui.get_tool_output_path().to_string(),
                kind,
                &snapshot,
            );
            let req = JobRequest::new(kind, &input, &output);
            start_job(&ui, &rx_slot, req);
        });
    }

    // --- Poll worker events on the UI thread ------------------------
    let timer = slint::Timer::default();
    {
        let ui_weak = ui.as_weak();
        let rx_slot = Rc::clone(&rx_slot);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(80),
            move || {
                let Some(ui) = ui_weak.upgrade() else {
                    return;
                };
                let receiver = rx_slot.borrow_mut().take();
                let Some(receiver) = receiver else {
                    return;
                };
                let mut finished = false;
                while let Ok(event) = receiver.try_recv() {
                    match event {
                        JobEvent::Log(line) => {
                            let mut text = ui.get_log_text().to_string();
                            text.push_str(&line);
                            text.push('\n');
                            ui.set_log_text(text.into());
                        }
                        JobEvent::Progress(value) => {
                            ui.set_progress(value as f32);
                        }
                        JobEvent::Done(Ok(msg)) => {
                            ui.set_running(false);
                            ui.set_progress(100.0);
                            ui.set_status_text(msg.into());
                            finished = true;
                        }
                        JobEvent::Done(Err(msg)) => {
                            ui.set_running(false);
                            ui.set_progress(0.0);
                            ui.set_status_text(format!("失败: {msg}").into());
                            let mut text = ui.get_log_text().to_string();
                            text.push_str(&format!("错误: {msg}\n"));
                            ui.set_log_text(text.into());
                            finished = true;
                        }
                    }
                }
                if !finished {
                    *rx_slot.borrow_mut() = Some(receiver);
                }
            },
        );
    }

    ui.set_status_text(
        if settings.borrow().language == Language::En {
            "Ready".into()
        } else {
            "就绪".into()
        },
    );
    ui.run().expect("failed to run AppWindow");
}
