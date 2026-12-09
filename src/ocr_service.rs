//! One lazy, reusable OCR backend, owned entirely by its worker thread.
use crate::{
    capture::CroppedImage,
    plugins::{self, OcrDriver, OcrPlugin},
};
use gooosnip_ocr::{BgraImage, OcrBackend, OcrError, OcrResult, RapidOcr, WinRtOcr};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread::JoinHandle,
};

pub(crate) struct Ticket {
    pub(crate) receiver: Receiver<gooosnip_ocr::Result<OcrResult>>,
    canceled: Arc<AtomicBool>,
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Release);
    }
}
struct Job {
    image: CroppedImage,
    response: SyncSender<gooosnip_ocr::Result<OcrResult>>,
    canceled: Arc<AtomicBool>,
}
pub(crate) struct Service {
    sender: Option<SyncSender<Option<Job>>>,
    stop: Arc<AtomicBool>,
    available: bool,
    thread: Option<JoinHandle<()>>,
}
#[derive(Clone)]
pub(crate) struct Client {
    sender: SyncSender<Option<Job>>,
    stop: Arc<AtomicBool>,
    available: bool,
}
impl Service {
    /// Discover installed OCR plugins (`plugins/*/plugin.json` + legacy
    /// `ocr-assets/` fallback) and wire automatic Windows WinRT OCR fallback.
    pub(crate) fn discover() -> std::io::Result<Self> {
        Self::with_plugins(plugins::discover_ocr_plugins())
    }

    pub(crate) fn with_plugins(plugins: Vec<OcrPlugin>) -> std::io::Result<Self> {
        let available = !plugins.is_empty() || WinRtOcr::is_available();
        Self::with_factory(available, move || load_backend(&plugins))
    }
    fn with_factory(
        available: bool,
        mut factory: impl FnMut() -> gooosnip_ocr::Result<Box<dyn OcrBackend>> + Send + 'static,
    ) -> std::io::Result<Self> {
        // At most one running and one queued crop; submit never blocks the UI.
        let (sender, receiver) = mpsc::sync_channel::<Option<Job>>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = std::thread::Builder::new()
            .name("gooosnip-ocr".into())
            .spawn(move || {
                let mut engine: Option<Box<dyn OcrBackend>> = None;
                while let Ok(job) = receiver.recv() {
                    if stopped.load(Ordering::Acquire) {
                        break;
                    }
                    let Some(job) = job else {
                        break;
                    };
                    if job.canceled.load(Ordering::Acquire) {
                        continue;
                    }
                    let result = (|| {
                        if engine.is_none() {
                            engine = Some(factory()?);
                        }
                        if job.canceled.load(Ordering::Acquire) || stopped.load(Ordering::Acquire) {
                            return Err(OcrError::new("canceled", crate::i18n::ocr_canceled()));
                        }
                        let result = engine.as_mut().unwrap().recognize(BgraImage {
                            width: job.image.width as u32,
                            height: job.image.height as u32,
                            pixels: &job.image.pixels,
                        });
                        if result.is_err() {
                            engine = None;
                        }
                        result
                    })();
                    if !job.canceled.load(Ordering::Acquire) && !stopped.load(Ordering::Acquire) {
                        let _ = job.response.send(result);
                    }
                }
                // The !Send backend and native DLL are destroyed on this thread.
            })?;
        Ok(Self {
            sender: Some(sender),
            stop,
            available,
            thread: Some(thread),
        })
    }
    pub(crate) fn client(&self) -> Client {
        Client {
            sender: self.sender.as_ref().unwrap().clone(),
            stop: self.stop.clone(),
            available: self.available,
        }
    }
    #[cfg(test)]
    pub(crate) fn submit(&self, image: CroppedImage) -> gooosnip_ocr::Result<Ticket> {
        self.client().submit(image)
    }
    #[cfg(test)]
    pub(crate) fn with_test_backend(
        factory: impl FnMut() -> gooosnip_ocr::Result<Box<dyn OcrBackend>> + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::with_factory(true, factory)
    }
}

/// Prefer installed OCR plugins in priority order; automatically fall back to
/// Windows built-in WinRT OCR when no plugin is installed or all plugins fail.
fn load_backend(plugins: &[OcrPlugin]) -> gooosnip_ocr::Result<Box<dyn OcrBackend>> {
    let mut last_error = None;
    for plugin in plugins {
        let loaded = match &plugin.driver {
            OcrDriver::RapidOcr(config) => {
                RapidOcr::load_config(config).map(|engine| Box::new(engine) as Box<dyn OcrBackend>)
            }
        };
        match loaded {
            Ok(engine) => {
                eprintln!(
                    "gooosnip: loaded OCR plugin '{}' ({})",
                    plugin.name, plugin.id
                );
                return Ok(engine);
            }
            Err(error) => {
                eprintln!(
                    "gooosnip: OCR plugin '{}' ({}) failed to load ({error}); trying next backend",
                    plugin.name, plugin.id
                );
                last_error = Some(error);
            }
        }
    }
    match WinRtOcr::new() {
        Ok(fallback) => Ok(Box::new(fallback)),
        Err(winrt_err) => Err(last_error.unwrap_or(winrt_err)),
    }
}

impl Client {
    pub(crate) fn is_available(&self) -> bool {
        self.available
    }
    pub(crate) fn submit(&self, image: CroppedImage) -> gooosnip_ocr::Result<Ticket> {
        if self.stop.load(Ordering::Acquire) {
            return Err(OcrError::new("queue", crate::i18n::ocr_queue_stopped()));
        }
        let (response, receiver) = mpsc::sync_channel(1);
        let canceled = Arc::new(AtomicBool::new(false));
        self.sender
            .try_send(Some(Job {
                image,
                response,
                canceled: canceled.clone(),
            }))
            .map_err(|e| {
                OcrError::new(
                    "queue",
                    match e {
                        mpsc::TrySendError::Full(_) => crate::i18n::ocr_queue_busy(),
                        mpsc::TrySendError::Disconnected(_) => crate::i18n::ocr_worker_stopped(),
                    },
                )
            })?;
        Ok(Ticket { receiver, canceled })
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(None);
        }
        // Worker never waits on the UI. Finish an in-flight native call, then
        // release the model and queued pixels before the application exits.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    #[test]
    fn shutdown_wakes_the_worker_even_with_an_overlay_client_alive() {
        let service =
            Service::with_factory(true, || panic!("idle worker should not load models")).unwrap();
        let client = service.client();
        assert!(client.is_available());
        drop(service);
        assert!(client.submit(image()).is_err());
    }
    fn image() -> CroppedImage {
        CroppedImage {
            width: 1,
            height: 1,
            pixels: vec![255; 4],
        }
    }
    struct Fake(Arc<AtomicUsize>);
    impl OcrBackend for Fake {
        fn name(&self) -> &'static str {
            "test"
        }
        fn recognize(&mut self, image: BgraImage<'_>) -> gooosnip_ocr::Result<OcrResult> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(OcrResult {
                backend: self.name(),
                width: image.width,
                height: image.height,
                lines: vec![],
            })
        }
    }
    #[test]
    fn worker_is_lazy_reuses_the_backend_and_survives_initialization_failure() {
        let created = Arc::new(AtomicUsize::new(0));
        let called = Arc::new(AtomicUsize::new(0));
        let (a, b) = (created.clone(), called.clone());
        let service = Service::with_factory(true, move || {
            if a.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(OcrError::new("test", "missing model"));
            }
            Ok(Box::new(Fake(b.clone())))
        })
        .unwrap();
        assert_eq!(created.load(Ordering::SeqCst), 0);
        assert!(service
            .submit(image())
            .unwrap()
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .is_err());
        for _ in 0..2 {
            assert!(service
                .submit(image())
                .unwrap()
                .receiver
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap()
                .is_ok());
        }
        assert_eq!(created.load(Ordering::SeqCst), 2);
        assert_eq!(called.load(Ordering::SeqCst), 2);
    }
    #[test]
    fn canceled_queued_jobs_are_skipped_and_queue_submission_is_nonblocking() {
        let (entered, started) = mpsc::sync_channel(1);
        let (release, wait) = mpsc::sync_channel(1);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let service = Service::with_factory(true, move || {
            entered.send(()).unwrap();
            wait.recv().unwrap();
            Ok(Box::new(Fake(count.clone())))
        })
        .unwrap();
        let first = service.submit(image()).unwrap();
        started
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        let queued = service.submit(image()).unwrap();
        assert!(service.submit(image()).is_err());
        drop(queued);
        release.send(()).unwrap();
        first
            .receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .unwrap();
        drop(service);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn missing_plugin_pack_falls_back_to_winrt_ocr_when_available() {
        let service = Service::with_plugins(Vec::new()).unwrap();
        assert_eq!(service.client().is_available(), WinRtOcr::is_available());
        if WinRtOcr::is_available() {
            let reply = service
                .submit(CroppedImage {
                    width: 64,
                    height: 32,
                    pixels: vec![255; 64 * 32 * 4],
                })
                .unwrap()
                .receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap();
            assert_eq!(reply.backend, "windows-winrt-ocr");
        }
    }
}
