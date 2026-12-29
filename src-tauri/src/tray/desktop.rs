// Windows and Linux expose live details in the pinned item's native menu.
// Windows also has a tooltip, while AppIndicator can show rates on the panel.
use super::{frame_interval, Labels, Menu, MenuItem, Reading, Server};
use tauri::{image::Image, tray::TrayIcon};

const FRAMES: [Image<'static>; 5] = [
    tauri::include_image!("icons/tray/cat0.png"),
    tauri::include_image!("icons/tray/cat1.png"),
    tauri::include_image!("icons/tray/cat2.png"),
    tauri::include_image!("icons/tray/cat3.png"),
    tauri::include_image!("icons/tray/cat4.png"),
];

fn tinted(frame: &Image<'_>) -> Image<'static> {
    // These platforms have no template images, so use a mark that stays
    // visible against both a light and a dark taskbar.
    let mut pixels = frame.rgba().to_vec();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel[..3].copy_from_slice(&[92, 136, 246]);
    }
    Image::new_owned(pixels, frame.width(), frame.height())
}

pub struct Presentation {
    lines: [MenuItem; 3],
    interval: Option<u64>,
    #[cfg(windows)]
    animation: Option<tauri::async_runtime::JoinHandle<()>>,
}

impl Presentation {
    pub fn new(tray: &TrayIcon) -> tauri::Result<Self> {
        let line = || MenuItem::new(tray.app_handle(), "—", false, None::<&str>);
        Ok(Self {
            lines: [line()?, line()?, line()?],
            interval: None,
            #[cfg(windows)]
            animation: None,
        })
    }

    pub fn add_details(&self, menu: &Menu) -> tauri::Result<()> {
        for line in &self.lines {
            menu.append(line)?;
        }
        Ok(())
    }

    pub fn refresh(
        &mut self,
        tray: &TrayIcon,
        server: &Server,
        labels: &Labels,
        _theme: &str,
        reading: &Reading,
    ) -> tauri::Result<()> {
        let summary = labels
            .gauges
            .iter()
            .zip(reading.gauges)
            .map(|(name, value)| {
                let value = value.map_or_else(|| "—".into(), |n| format!("{n:.0}%"));
                format!("{name} {value}")
            })
            .collect::<Vec<_>>()
            .join("   ");
        let rates = reading.rates.join("   ");
        let detail = if !reading.status.is_empty() {
            &reading.status
        } else if reading.detail.is_empty() {
            "—"
        } else {
            &reading.detail
        };
        self.lines[0].set_text(&summary)?;
        self.lines[1].set_text(detail)?;
        self.lines[2].set_text(&rates)?;
        let headline = if reading.status.is_empty() {
            &rates
        } else {
            &reading.status
        };
        tray.set_tooltip(Some(format!("{}\n{summary}\n{headline}", server.name)))?;
        if let Some(cpu) = reading.gauges[0] {
            tray.set_title(Some(format!("{} {cpu:.0}%   {headline}", labels.gauges[0])))?;
        } else {
            tray.set_title(Some(headline))?;
        }

        // AppIndicator writes every new icon to a temporary PNG. Avoid that
        // work at frame rate and change the image only on connect/disconnect.
        let interval = frame_interval(reading.gauges[0]);
        if self.interval == Some(interval) {
            return Ok(());
        }
        #[cfg(windows)]
        if let Some(worker) = self.animation.take() {
            worker.abort();
        }
        if interval == 0 {
            tray.set_icon(Some(tinted(&tauri::include_image!(
                "icons/tray/offline.png"
            ))))?;
        } else {
            if self.interval.unwrap_or(0) == 0 {
                tray.set_icon(Some(tinted(&FRAMES[0])))?;
            }
            #[cfg(windows)]
            {
                let tray = tray.clone();
                let frames = FRAMES.each_ref().map(tinted);
                self.animation = Some(tauri::async_runtime::spawn(async move {
                    let mut frame = 0;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(interval)).await;
                        frame = (frame + 1) % frames.len();
                        if tray.set_icon(Some(frames[frame].clone())).is_err() {
                            break;
                        }
                    }
                }));
            }
        }
        self.interval = Some(interval);
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for Presentation {
    fn drop(&mut self) {
        if let Some(worker) = self.animation.take() {
            worker.abort();
        }
    }
}
