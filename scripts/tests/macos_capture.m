// Runs on macOS without screen-recording or accessibility permissions.
#import <ApplicationServices/ApplicationServices.h>
#include <assert.h>
static dispatch_semaphore_t releasedKey;
static void observeEvent(CGEventTapLocation location, CGEventRef event) {
    if (CGEventGetType(event) == kCGEventKeyUp) dispatch_semaphore_signal(releasedKey);
}
#define CGEventPost observeEvent
#include "../../src/platform/macos/native.m"
#undef CGEventPost

static atomic_bool cancelled;
static bool canEncode = true;
static int frames;
void rs_mac_release_io(void *io) {}
bool rs_mac_wants_keyframe(void *io) { return false; }
bool rs_mac_can_encode(void *io) { return canEncode; }
bool rs_mac_cancelled(void *io) { return atomic_load(&cancelled); }
void rs_mac_waiting_for_keyframe(void *io) { abort(); }
void rs_mac_audio(void *io, const float *pcm, size_t count) {}
void rs_mac_error(void *io, const char *error, bool recoverable) {
    fprintf(stderr, "%s\n", error);
    abort();
}
bool rs_mac_video(void *io, const uint8_t *bytes, size_t size, bool key, bool fresh, uint64_t age) {
    if (frames != 1) assert(key);
    assert(fwrite(bytes, 1, size, stdout) == size);
    frames++;
    return true;
}

static void deliver(RSMacStream *s, SCFrameStatus state) {
    CVPixelBufferRef pixels = blackFrame(s->_width, s->_height, s->_pixelFormat);
    assert(pixels);
    assert(CVPixelBufferLockBaseAddress(pixels, 0) == kCVReturnSuccess);
    memset(CVPixelBufferGetBaseAddressOfPlane(pixels, 0), 160,
           CVPixelBufferGetHeightOfPlane(pixels, 0) * CVPixelBufferGetBytesPerRowOfPlane(pixels, 0));
    CVPixelBufferUnlockBaseAddress(pixels, 0);
    CMVideoFormatDescriptionRef desc = NULL;
    assert(CMVideoFormatDescriptionCreateForImageBuffer(NULL, pixels, &desc) == noErr);
    CMSampleBufferRef sample = NULL;
    CMSampleTimingInfo timing = {CMTimeMake(1, 60), CMTimeMake(frames, 60), kCMTimeInvalid};
    assert(CMSampleBufferCreateReadyWithImageBuffer(NULL, pixels, desc, &timing, &sample) == noErr);
    NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, true);
    NSMutableDictionary *first = attachments.firstObject;
    first[SCStreamFrameInfoStatus] = @(state);
    [s consumeSample:sample ofType:SCStreamOutputTypeScreen];
    // A complete or blank frame is encoded on arrival; an idle one waits for the clock.
    if (state == SCFrameStatusIdle) [s tick];
    assert(VTCompressionSessionCompleteFrames(s->_encoder, kCMTimeInvalid) == noErr);
    CFRelease(sample);
    CFRelease(desc);
    CVPixelBufferRelease(pixels);
}

static void verifyStaleCallbackIsDiscarded(void) {
    RSMacStream *s = [RSMacStream new];
    s->_firstFrame = dispatch_semaphore_create(0);
    dispatch_semaphore_t decoded = dispatch_semaphore_create(0);
    dispatch_semaphore_t phaseChanged = dispatch_semaphore_create(0);
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    RSFrameContext frame = {.epoch = 0, .captured = CMClockGetTime(CMClockGetHostTimeClock())};
    int alreadyPublished = frames;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0), ^{
        // Model an old callback that has finished Annex B conversion but has yet to publish.
        NSData *bytes = [NSData dataWithBytes:"old" length:3];
        dispatch_semaphore_signal(decoded);
        assert(dispatch_semaphore_wait(phaseChanged, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC)) == 0);
        [s publishEncodedFrame:bytes keyframe:true status:noErr dropped:false context:frame];
        dispatch_semaphore_signal(done);
    });
    assert(dispatch_semaphore_wait(decoded, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC)) == 0);
    [s advanceScreenPhase];
    dispatch_semaphore_signal(phaseChanged);
    assert(dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC)) == 0);
    assert(frames == alreadyPublished);
    assert(s->_awaitKey);
    assert(s->_forceIDR);
}

int main(void) {
    @autoreleasepool {
        RSMacStream *s = [RSMacStream new];
        s->_width = 128;
        s->_height = 128;
        s->_fps = 60;
        s->_matrix = kCVImageBufferYCbCrMatrix_ITU_R_709_2;
        s->_pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
        s->_firstFrame = dispatch_semaphore_create(0);
        // Allow the software encoder on virtual macOS runners.
        assert(VTCompressionSessionCreate(NULL, 128, 128, kCMVideoCodecType_H264,
                                          NULL, NULL, NULL, NULL, NULL, &s->_encoder) == noErr);
        assert(VTSessionSetProperty(s->_encoder, kVTCompressionPropertyKey_AllowFrameReordering,
                                    kCFBooleanFalse) == noErr);
        s->_forceIDR = true;
        deliver(s, SCFrameStatusComplete);
        assert(frames == 1);
        deliver(s, SCFrameStatusIdle);
        deliver(s, SCFrameStatusBlank);
        deliver(s, SCFrameStatusComplete);
        assert(frames == 4);
        canEncode = false;
        deliver(s, SCFrameStatusBlank);
        deliver(s, SCFrameStatusComplete);
        assert(frames == 4);
        canEncode = true;
        for (int i = 0; i < 2; ++i) {
            [s tick];
            assert(VTCompressionSessionCompleteFrames(s->_encoder, kCMTimeInvalid) == noErr);
        }
        assert(frames == 6);
        // A picture still inside VideoToolbox defers the next tick instead of queueing.
        atomic_store(&s->_inFlight, 1);
        [s tick];
        assert(frames == 6 && s->_pendingTick);
        atomic_store(&s->_inFlight, 0);
        s->_pendingTick = false;
        // A dropped picture needs no keyframe.
        RSFrameContext current = {.epoch = s->_screenEpoch, .captured = CMClockGetTime(CMClockGetHostTimeClock())};
        [s publishEncodedFrame:nil keyframe:false status:noErr dropped:true context:current];
        assert(!s->_forceIDR && !s->_awaitKey);
        verifyStaleCallbackIsDiscarded();

        dispatch_queue_t background = dispatch_get_global_queue(QOS_CLASS_DEFAULT, 0);
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 50 * NSEC_PER_MSEC), background, ^{
            atomic_store(&cancelled, true);
        });
        NSString *error = waitForStart(s, dispatch_semaphore_create(0), 2, @"timeout");
        assert([error isEqualToString:@"Подключение завершено"]);

        releasedKey = dispatch_semaphore_create(0);
        s->_input.keys['A'] = true;
        s->_videoQueue = dispatch_queue_create("test.stalled-video", DISPATCH_QUEUE_SERIAL);
        dispatch_async(s->_videoQueue, ^{
            assert(dispatch_semaphore_wait(releasedKey, dispatch_time(DISPATCH_TIME_NOW, 3*NSEC_PER_SEC)) == 0);
        });
        [s close];
        return 0;
    }
}
