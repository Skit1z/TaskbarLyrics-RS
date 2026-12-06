// 临时诊断：列出当前 SMTC 会话及其播放状态（不提交）。
use std::future::IntoFuture;
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager as Manager,
};

fn main() {
    let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let manager = Manager::RequestAsync().unwrap().into_future().await.unwrap();
        let sessions = manager.GetSessions().unwrap();
        let count = sessions.Size().unwrap_or(0);
        println!("sessions={count}");
        for i in 0..count {
            let session = sessions.GetAt(i).unwrap();
            let app_id = session.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default();
            let status = session.GetPlaybackInfo().ok()
                .and_then(|info| info.PlaybackStatus().ok())
                .map(|s| format!("{s:?}")).unwrap_or_else(|| "?".into());
            let timeline = session.GetTimelineProperties().ok().map(|t| {
                (t.Position().map(|p| p.Duration).unwrap_or(0) / 10_000,
                 t.EndTime().map(|e| e.Duration).unwrap_or(0) / 10_000)
            });
            println!("  [{i}] app='{app_id}' status={status} (pos,end)ms={timeline:?}");
        }
    });
}
