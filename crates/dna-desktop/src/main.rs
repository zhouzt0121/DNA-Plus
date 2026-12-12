mod job;

use job::{JobEvent, JobKind, JobRequest};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

slint::include_modules!();

fn main() {
    let ui = AppWindow::new().expect("failed to create AppWindow");

    let rx_slot: Rc<RefCell<Option<Receiver<JobEvent>>>> = Rc::new(RefCell::new(None));

    // --- Navigation -------------------------------------------------
    {
        let ui_weak = ui.as_weak();
        ui.on_page_changed(move |page| {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_page(page);
            }
        });
    }

    // --- File pickers (rfd) -----------------------------------------
    {
        let ui_weak = ui.as_weak();
        ui.on_pick_input(move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("选择输入镜像")
                .pick_file()
            {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_input_path(path.display().to_string().into());
                }
            }
        });
    }
    {
        let ui_weak = ui.as_weak();
        ui.on_pick_output(move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("选择输出路径")
                .set_file_name("output.img")
                .save_file()
            {
                if let Some(ui) = ui_weak.upgrade() {
                    ui.set_output_path(path.display().to_string().into());
                }
            }
        });
    }

    // --- Start job on a background thread ---------------------------
    {
        let ui_weak = ui.as_weak();
        let rx_slot = Rc::clone(&rx_slot);
        ui.on_start_job(move || {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            if ui.get_running() {
                return;
            }
            let input = PathBuf::from(ui.get_input_path().to_string());
            let output = PathBuf::from(ui.get_output_path().to_string());
            let req = JobRequest::new(JobKind::Extract, &input, &output);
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
                let mut log = move |s: String| {
                    let _ = tx_log.send(JobEvent::Log(s));
                };
                let mut progress = |_p: u8| {};
                let result = job::run_job(&req, &mut log, &mut progress);
                let event = match result {
                    Ok(()) => JobEvent::Done(Ok("完成".to_string())),
                    Err(e) => JobEvent::Done(Err(e.to_string())),
                };
                let _ = tx.send(event);
            });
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

    ui.set_status_text("就绪".into());
    ui.run().expect("failed to run AppWindow");
}
