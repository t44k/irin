//! The time and date: the menubar's big clock and the line under it.

use crate::rinimenu::plugin::{Cx, Plugin, PluginInfo, WidgetSpec, WidgetView};

pub struct Clock {
    info: PluginInfo,
}

impl Clock {
    pub fn new() -> Clock {
        Clock {
            info: PluginInfo {
                id: "clock".into(),
                title: "Clock".into(),
                glyph: "\u{f0954}".into(),
                page: false,
                widgets: vec![WidgetSpec::new("clock", "Clock"), WidgetSpec::new("date", "Date")],
            },
        }
    }
}

impl Plugin for Clock {
    fn info(&self) -> &PluginInfo {
        &self.info
    }

    fn widget(&self, id: &str, cx: &Cx<'_>) -> Option<WidgetView> {
        let menu = &cx.config.menu;
        let format = match id {
            "clock" => &menu.clock_format,
            "date" => &menu.date_format,
            _ => return None,
        };
        Some(WidgetView { text: Some(cx.now.format(format).to_string()), ..WidgetView::default() })
    }
}
