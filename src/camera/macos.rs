//! The webcam of a Mac, through AVFoundation.

use std::sync::mpsc::{RecvTimeoutError, SyncSender, channel, sync_channel};
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::DispatchQueue;
use image::RgbaImage;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceInput,
    AVCaptureOutput, AVCaptureSession, AVCaptureSessionPreset1280x720, AVCaptureVideoDataOutput,
    AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeVideo,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use super::{Problem, from_bgra};

/// How long it may take to begin.
const PATIENCE: Duration = Duration::from_secs(12);
/// How often to check whether it is still needed.
const CHECK: Duration = Duration::from_millis(100);

define_class!(
    // SAFETY: NSObject has no requirements for its subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = SyncSender<RgbaImage>]
    struct Receiver;

    unsafe impl NSObjectProtocol for Receiver {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Receiver {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn receive(
            &self,
            _output: &AVCaptureOutput,
            sample: &CMSampleBuffer,
            _connection: &AVCaptureConnection,
        ) {
            if let Some(picture) = picture(sample) {
                // Those that come while the last one is being looked at are not needed.
                let _ = self.ivars().try_send(picture);
            }
        }
    }
);

impl Receiver {
    fn new(send: SyncSender<RgbaImage>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(send);
        // SAFETY: this is the initializer of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

fn picture(sample: &CMSampleBuffer) -> Option<RgbaImage> {
    // SAFETY: the sample is valid as long as it is borrowed.
    let buffer = unsafe { sample.image_buffer() }?;
    let flags = CVPixelBufferLockFlags::ReadOnly;
    // SAFETY: it is unlocked below, with the same flags.
    if unsafe { CVPixelBufferLockBaseAddress(&buffer, flags) } != 0 {
        return None;
    }
    let (width, height) = (
        CVPixelBufferGetWidth(&buffer),
        CVPixelBufferGetHeight(&buffer),
    );
    let row = CVPixelBufferGetBytesPerRow(&buffer);
    let start = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
    let picture = (!start.is_null()).then(|| {
        // SAFETY: a locked buffer has `height` rows of `row` bytes, which do not change.
        let bytes = unsafe { std::slice::from_raw_parts(start, row * height) };
        from_bgra(bytes, width, height, row)
    });
    // SAFETY: it was locked above.
    unsafe { CVPixelBufferUnlockBaseAddress(&buffer, flags) };
    picture.flatten()
}

/// Asks the user, if the system never did.
fn is_allowed(is_open: &dyn Fn() -> bool) -> Result<bool, Problem> {
    // SAFETY: these only read a constant, and the state of the program.
    let video = unsafe { AVMediaTypeVideo }.ok_or(Problem::Absent)?;
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(video) };
    if status != AVAuthorizationStatus::NotDetermined {
        return Ok(status == AVAuthorizationStatus::Authorized);
    }
    let (send, answer) = channel();
    let handler = RcBlock::new(move |is_allowed: Bool| {
        // Nobody listens if the window was closed in the meantime.
        let _ = send.send(is_allowed.as_bool());
    });
    // SAFETY: the block may be called from any thread, as what it holds can be sent.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(video, &handler) };
    while is_open() {
        match answer.recv_timeout(CHECK) {
            Ok(is_allowed) => return Ok(is_allowed),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(false)
}

pub fn watch(is_open: &dyn Fn() -> bool, give: &mut dyn FnMut(RgbaImage)) -> Result<(), Problem> {
    if !is_allowed(is_open)? {
        // It may also have been closed in the meantime.
        return if is_open() {
            Err(Problem::Denied)
        } else {
            Ok(())
        };
    }
    let (send, pictures) = sync_channel(1);
    let receiver = Receiver::new(send);
    // SAFETY: all of this may be used from any thread, one at a time.
    let session = unsafe {
        let video = AVMediaTypeVideo.ok_or(Problem::Absent)?;
        let device = AVCaptureDevice::defaultDeviceWithMediaType(video).ok_or(Problem::Absent)?;
        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device)
            .map_err(|error| Problem::Other(error.localizedDescription().to_string()))?;
        let output = AVCaptureVideoDataOutput::new();
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let key: &NSString = kCVPixelBufferPixelFormatTypeKey.as_ref();
        let settings: Retained<NSDictionary<NSString, AnyObject>> =
            NSDictionary::from_retained_objects(
                &[key],
                &[Retained::into_super(Retained::into_super(
                    Retained::into_super(format),
                ))],
            );
        output.setVideoSettings(Some(&settings));
        output.setAlwaysDiscardsLateVideoFrames(true);
        let queue = DispatchQueue::new("io.github.getconchiglia.conchiglia.webcam", None);
        let delegate = ProtocolObject::from_ref(&*receiver);
        output.setSampleBufferDelegate_queue(Some(delegate), Some(&queue));

        let session = AVCaptureSession::new();
        if !session.canAddInput(&input) || !session.canAddOutput(&output) {
            return Err(Problem::Other("another program may be using it".into()));
        }
        session.beginConfiguration();
        session.addInput(&input);
        session.addOutput(&output);
        if session.canSetSessionPreset(AVCaptureSessionPreset1280x720) {
            session.setSessionPreset(AVCaptureSessionPreset1280x720);
        }
        session.commitConfiguration();
        session.startRunning();
        session
    };
    let mut last = Instant::now();
    let mut result = Ok(());
    while is_open() {
        match pictures.recv_timeout(CHECK) {
            Ok(picture) => {
                last = Instant::now();
                give(picture);
            }
            Err(_) if last.elapsed() > PATIENCE => {
                result = Err(Problem::Other("it shows nothing".into()));
                break;
            }
            Err(_) => {}
        }
    }
    // SAFETY: as above.
    unsafe { session.stopRunning() };
    result
}
