use native_windows_gui as nwg;
use native_windows_gui::{CharFormat};
use std::cell::RefCell;
use std::rc::Rc;
use std::process::Command;
use std::fs;

pub fn run_idle() {
    nwg::init().expect("Failed to init Native Windows GUI");

    let mut font = nwg::Font::default();
    nwg::Font::builder()
        .family("Consolas")
        .size(16)
        .build(&mut font)
        .unwrap();

    let exe_dir = std::env::current_exe().unwrap_or_default();
    let exe_dir = exe_dir.parent().unwrap_or(std::path::Path::new(""));
    let icon_path = exe_dir.join("blaze.ico");

    let mut icon = Default::default();
    let has_icon = nwg::Icon::builder()
        .source_file(Some(icon_path.to_str().unwrap_or("blaze.ico")))
        .strict(false)
        .build(&mut icon)
        .is_ok();

    let mut window = Default::default();
    let mut w_builder = nwg::Window::builder()
        .size((800, 600))
        .position((300, 300))
        .title("Blaze IDLE - Untitled");
        
    if has_icon {
        w_builder = w_builder.icon(Some(&icon));
    }
    
    w_builder.build(&mut window).unwrap();

    // -- Menus --
    let mut file_menu = Default::default();
    nwg::Menu::builder().text("&File").parent(&window).build(&mut file_menu).unwrap();

    let mut new_item = Default::default();
    nwg::MenuItem::builder().text("&New").parent(&file_menu).build(&mut new_item).unwrap();
    
    let mut open_item = Default::default();
    nwg::MenuItem::builder().text("&Open...").parent(&file_menu).build(&mut open_item).unwrap();
    
    let mut save_item = Default::default();
    nwg::MenuItem::builder().text("&Save").parent(&file_menu).build(&mut save_item).unwrap();
    
    let mut save_as_item = Default::default();
    nwg::MenuItem::builder().text("Save &As...").parent(&file_menu).build(&mut save_as_item).unwrap();
    
    let mut exit_item = Default::default();
    nwg::MenuItem::builder().text("E&xit").parent(&file_menu).build(&mut exit_item).unwrap();

    let mut run_menu = Default::default();
    nwg::Menu::builder().text("&Run").parent(&window).build(&mut run_menu).unwrap();

    let mut run_module_item = Default::default();
    nwg::MenuItem::builder().text("Run Module (F5)").parent(&run_menu).build(&mut run_module_item).unwrap();

    let mut theme_menu = Default::default();
    nwg::Menu::builder().text("&Theme").parent(&window).build(&mut theme_menu).unwrap();
    
    let mut light_theme_item = Default::default();
    nwg::MenuItem::builder().text("Light Mode").parent(&theme_menu).build(&mut light_theme_item).unwrap();
    
    let mut dark_theme_item = Default::default();
    nwg::MenuItem::builder().text("Dark Mode").parent(&theme_menu).build(&mut dark_theme_item).unwrap();

    let mut help_menu = Default::default();
    nwg::Menu::builder().text("&Help").parent(&window).build(&mut help_menu).unwrap();

    let mut ref_item = Default::default();
    nwg::MenuItem::builder().text("Blaze Language Reference").parent(&help_menu).build(&mut ref_item).unwrap();

    let mut about_item = Default::default();
    nwg::MenuItem::builder().text("About Blaze IDLE").parent(&help_menu).build(&mut about_item).unwrap();

    // -- Dialogs --
    let mut open_dialog = Default::default();
    nwg::FileDialog::builder()
        .title("Open Blaze Script")
        .action(nwg::FileDialogAction::Open)
        .filters("Blaze Scripts(*.bl)|Any(*.*)")
        .build(&mut open_dialog).unwrap();

    let mut save_dialog = Default::default();
    nwg::FileDialog::builder()
        .title("Save Blaze Script")
        .action(nwg::FileDialogAction::Save)
        .filters("Blaze Scripts(*.bl)|Any(*.*)")
        .build(&mut save_dialog).unwrap();

    // -- Controls --
    let mut code_box = Default::default();
    nwg::RichTextBox::builder()
        .parent(&window)
        .text("# Write Blaze code here...\n\nprint(\"Hello from IDLE!\")")
        .font(Some(&font))
        .build(&mut code_box)
        .unwrap();
        
    let mut output_box = Default::default();
    nwg::RichTextBox::builder()
        .parent(&window)
        .text("Output will appear here...")
        .font(Some(&font))
        .readonly(true)
        .build(&mut output_box)
        .unwrap();

    let mut status_bar = Default::default();
    nwg::StatusBar::builder()
        .parent(&window)
        .text("Lines: 3")
        .build(&mut status_bar)
        .unwrap();

    // -- Layout --
    let layout = Default::default();
    nwg::GridLayout::builder()
        .parent(&window)
        .spacing(4)
        .margin([4, 4, 30, 4]) // Bottom margin to make room for status bar
        .child_item(nwg::GridLayoutItem::new(&code_box, 0, 0, 1, 3)) // code box takes 3 rows
        .child_item(nwg::GridLayoutItem::new(&output_box, 0, 3, 1, 1)) // output box takes 1 row
        .build(&layout).unwrap();

    // -- App State --
    let window = Rc::new(window);
    let code_box = Rc::new(RefCell::new(code_box));
    let output_box = Rc::new(RefCell::new(output_box));
    let status_bar = Rc::new(RefCell::new(status_bar));
    let current_file = Rc::new(RefCell::new(None::<String>));
    let is_dark = Rc::new(RefCell::new(false));

    let events_window = window.clone();
    let events_code_box = code_box.clone();
    let events_output_box = output_box.clone();
    let events_status_bar = status_bar.clone();
    let events_current_file = current_file.clone();
    let events_is_dark = is_dark.clone();

    let open_dialog = Rc::new(open_dialog);
    let save_dialog = Rc::new(save_dialog);

    let handler = nwg::full_bind_event_handler(&window.handle, move |evt, _evt_data, handle| {
        use nwg::Event as E;
        
        let update_status = || {
            let code = events_code_box.borrow().text();
            let lines = code.lines().count().max(1);
            events_status_bar.borrow_mut().set_text(0, &format!("Lines: {}", lines));
        };

        let reformat_box = |b: &nwg::RichTextBox| {
            let mut fmt: CharFormat = Default::default();
            if *events_is_dark.borrow() {
                fmt.text_color = Some([230, 230, 230]);
            } else {
                fmt.text_color = Some([0, 0, 0]);
            }
            let old_sel = b.selection();
            b.set_selection(0..b.len());
            b.set_char_format(&fmt);
            b.set_selection(old_sel);
        };

        let run_code = || {
            let code = events_code_box.borrow().text();
            let temp_file = ".blaze_idle_temp.bl";
            if let Err(e) = fs::write(temp_file, code) {
                events_output_box.borrow_mut().set_text(&format!("Failed to write temp file: {}", e));
                return;
            }

            let exe = std::env::current_exe().unwrap_or_else(|_| "blaze".into());
            let result = Command::new(exe)
                .arg("run")
                .arg(temp_file)
                .output();

            match result {
                Ok(output) => {
                    let mut log = String::new();
                    let stdout = String::from_utf8_lossy(&output.stdout).replace("\n", "\r\n");
                    let stderr = String::from_utf8_lossy(&output.stderr).replace("\n", "\r\n");
                    
                    if !stdout.is_empty() { log.push_str(&stdout); }
                    if !stderr.is_empty() {
                        if !log.is_empty() { log.push_str("\r\n--- STDERR ---\r\n"); }
                        log.push_str(&stderr);
                    }
                    if log.is_empty() { log.push_str("[No output]"); }
                    events_output_box.borrow_mut().set_text(&log);
                    reformat_box(&events_output_box.borrow());
                }
                Err(e) => {
                    events_output_box.borrow_mut().set_text(&format!("Failed to execute: {}", e));
                    reformat_box(&events_output_box.borrow());
                }
            }
        };

        match evt {
            E::OnWindowClose => {
                if handle == events_window.handle {
                    nwg::stop_thread_dispatch();
                }
            }
            E::OnTextInput | E::OnKeyPress | E::OnMousePress(_) => {
                if handle == events_code_box.borrow().handle {
                    update_status();
                }
            }
            E::OnMenuItemSelected => {
                if handle == new_item.handle {
                    events_code_box.borrow_mut().set_text("");
                    *events_current_file.borrow_mut() = None;
                    events_window.set_text("Blaze IDLE - Untitled");
                    update_status();
                } else if handle == open_item.handle {
                    if open_dialog.run(Some(&*events_window)) {
                        if let Ok(os_path) = open_dialog.get_selected_item() {
                            let file_path = os_path.into_string().unwrap();
                            if let Ok(content) = fs::read_to_string(&file_path) {
                                let crlf_content = content.replace("\r\n", "\n").replace("\n", "\r\n");
                                events_code_box.borrow_mut().set_text(&crlf_content);
                                reformat_box(&events_code_box.borrow());
                                *events_current_file.borrow_mut() = Some(file_path.clone());
                                events_window.set_text(&format!("Blaze IDLE - {}", file_path));
                                update_status();
                            }
                        }
                    }
                } else if handle == save_item.handle {
                    let current = events_current_file.borrow().clone();
                    if let Some(file_path) = current {
                        let content = events_code_box.borrow().text();
                        let _ = fs::write(&file_path, content);
                    } else {
                        // Act like Save As
                        if save_dialog.run(Some(&*events_window)) {
                            if let Ok(os_path) = save_dialog.get_selected_item() {
                                let file_path = os_path.into_string().unwrap();
                                let content = events_code_box.borrow().text();
                                let _ = fs::write(&file_path, content);
                                *events_current_file.borrow_mut() = Some(file_path.clone());
                                events_window.set_text(&format!("Blaze IDLE - {}", file_path));
                            }
                        }
                    }
                } else if handle == save_as_item.handle {
                    if save_dialog.run(Some(&*events_window)) {
                        if let Ok(os_path) = save_dialog.get_selected_item() {
                            let file_path = os_path.into_string().unwrap();
                            let content = events_code_box.borrow().text();
                            let _ = fs::write(&file_path, content);
                            *events_current_file.borrow_mut() = Some(file_path.clone());
                            events_window.set_text(&format!("Blaze IDLE - {}", file_path));
                        }
                    }
                } else if handle == exit_item.handle {
                    nwg::stop_thread_dispatch();
                } else if handle == run_module_item.handle {
                    run_code();
                } else if handle == light_theme_item.handle {
                    *events_is_dark.borrow_mut() = false;
                    let mut fmt: CharFormat = Default::default();
                    fmt.text_color = Some([0, 0, 0]); // Black text
                    let cb = events_code_box.borrow_mut();
                    let cb_sel = cb.selection();
                    cb.set_selection(0..cb.len());
                    cb.set_background_color([255, 255, 255]); // White BG
                    cb.set_char_format(&fmt);
                    cb.set_selection(cb_sel);
                    
                    let ob = events_output_box.borrow_mut();
                    let ob_sel = ob.selection();
                    ob.set_selection(0..ob.len());
                    ob.set_background_color([245, 245, 245]); 
                    ob.set_char_format(&fmt);
                    ob.set_selection(ob_sel);
                } else if handle == dark_theme_item.handle {
                    *events_is_dark.borrow_mut() = true;
                    let mut fmt: CharFormat = Default::default();
                    fmt.text_color = Some([230, 230, 230]); // Light gray text
                    
                    let cb = events_code_box.borrow_mut();
                    let cb_sel = cb.selection();
                    cb.set_selection(0..cb.len());
                    cb.set_background_color([30, 30, 30]); // Dark BG
                    cb.set_char_format(&fmt);
                    cb.set_selection(cb_sel);
                    
                    let ob = events_output_box.borrow_mut();
                    let ob_sel = ob.selection();
                    ob.set_selection(0..ob.len());
                    ob.set_background_color([20, 20, 20]);
                    ob.set_char_format(&fmt);
                    ob.set_selection(ob_sel);
                } else if handle == about_item.handle {
                    nwg::modal_info_message(&*events_window, "About Blaze IDLE", &format!("Blaze IDLE v{}\n\nA lightweight, natively compiled editor for the Blaze Programming Language.\nFeatures syntax tools, themes, and interactive execution.", env!("CARGO_PKG_VERSION")));
                } else if handle == ref_item.handle {
                    nwg::modal_info_message(&*events_window, "Language Reference", "Blaze Language\n\nComments: # to end of line\nVariables: x = 10\nMultiple: a, b = 1, 2\nFunctions: def foo(x) { return x * 2 }\nControl Flow: if / else, while, for i in range(10)\nErrors: try { ... } catch e { ... }\nBuilt-ins: print(), input(), len(), tuple(), set(), int()\nModules: import math, time, random, fs, json, net, crypto, sqlite, process");
                }
            }
            _ => {}
        }
    });

    nwg::dispatch_thread_events();
    nwg::unbind_event_handler(&handler);
}
