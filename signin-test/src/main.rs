// One WebView2 window on Gemini, to see whether Google allows sign-in in it.
// No page script, no IPC, no user-agent spoofing: a plain webview.
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::{WebContext, WebViewBuilder};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title("Sign-in test")
        .with_inner_size(LogicalSize::new(1000.0, 800.0))
        .build(&event_loop)?;

    // Login cookies stay in this folder, next to the exe. Delete it to sign out.
    let data = std::env::current_exe()?.with_file_name("webview-data");
    let mut context = WebContext::new(Some(data));
    let proxy = event_loop.create_proxy();
    let _webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url("https://gemini.google.com/app")
        // Show the real address in the title bar, so you can check it before typing.
        .with_on_page_load_handler(move |_, url| {
            let _ = proxy.send_event(url);
        })
        .build(&window)?;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(url) => {
                let shown = url.split(['?', '#']).next().unwrap_or_default();
                window.set_title(shown);
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    })
}
