#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#include <os/lock.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <signal.h>

extern void rs_mac_release_io(void *);
extern bool rs_mac_wants_keyframe(void *);
extern bool rs_mac_can_encode(void *);
extern bool rs_mac_cancelled(void *);
extern void rs_mac_waiting_for_keyframe(void *);
extern bool rs_mac_video(void *, const uint8_t *, size_t, bool, bool, uint64_t);
extern void rs_mac_audio(void *, const float *, size_t);
extern void rs_mac_error(void *, const char *, bool);

static NSURL *ownerPanelURL;
void rs_mac_set_panel_url(const char *url) {
    NSURL *value = [NSURL URLWithString:[NSString stringWithUTF8String:url]];
    dispatch_async(dispatch_get_main_queue(), ^{ ownerPanelURL = value; });
}
@interface RSHostMenu : NSObject
@property(nonatomic,strong) NSStatusItem *item;
- (instancetype)initWithIconData:(NSData *)data;
@end
@implementation RSHostMenu
- (instancetype)initWithIconData:(NSData *)data {
    if (!(self = [super init])) return nil;
    _item = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    NSImage *icon = [[NSImage alloc] initWithData:data];
    if (icon) {
        icon.size = NSMakeSize(18, 18);
        _item.button.image = icon;
        _item.button.imagePosition = NSImageOnly;
    } else {
        _item.button.title = @"R";
    }
    _item.button.toolTip = @"Rustyshine";
    [_item.button setAccessibilityLabel:@"Rustyshine"];
    NSMenu *menu = [NSMenu new];
    // The menu speaks the first preferred language of macOS: Russian, otherwise English.
    BOOL russian = [NSLocale.preferredLanguages.firstObject hasPrefix:@"ru"];
    NSArray *rows = russian
        ? @[@[@"Открыть панель Rustyshine", @"openPanel:"],
            @[@"Разрешить запись экрана и ввод…", @"requestPermissions:"],
            @[@"Завершить Rustyshine", @"quit:"]]
        : @[@[@"Open Rustyshine Panel", @"openPanel:"],
            @[@"Allow Screen Recording and Input…", @"requestPermissions:"],
            @[@"Quit Rustyshine", @"quit:"]];
    for (NSArray *row in rows) {
        NSMenuItem *item = [menu addItemWithTitle:row[0] action:NSSelectorFromString(row[1]) keyEquivalent:@""];
        item.target = self;
    }
    _item.menu = menu;
    return self;
}
- (void)openPanel:(id)sender {
    if (ownerPanelURL) [NSWorkspace.sharedWorkspace openURL:ownerPanelURL];
}
- (void)requestPermissions:(id)sender {
    if (!CGPreflightScreenCaptureAccess()) CGRequestScreenCaptureAccess();
    if (!AXIsProcessTrusted()) {
        NSDictionary *options = @{(__bridge NSString *)kAXTrustedCheckOptionPrompt:@YES};
        AXIsProcessTrustedWithOptions((__bridge CFDictionaryRef)options);
    }
}
- (void)quit:(id)sender { raise(SIGTERM); }
@end

void rs_mac_main_loop(const uint8_t *icon, size_t iconLength) {
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyAccessory];
        NSData *data = [NSData dataWithBytes:icon length:iconLength];
        __attribute__((objc_precise_lifetime)) RSHostMenu *menu = [[RSHostMenu alloc] initWithIconData:data];
        [app run];
        (void)menu;
    }
}
void rs_mac_end_main_loop(void) {
    dispatch_async(dispatch_get_main_queue(), ^{
        [NSApp stop:nil];
        NSEvent *wake = [NSEvent otherEventWithType:NSEventTypeApplicationDefined
            location:NSZeroPoint modifierFlags:0 timestamp:0 windowNumber:0 context:nil
            subtype:0 data1:0 data2:0];
        [NSApp postEvent:wake atStart:NO];
    });
}

static NSString *displayKey(CGDirectDisplayID display) {
    CFUUIDRef uuid = CGDisplayCreateUUIDFromDisplayID(display);
    if (!uuid) return nil;
    NSString *key = CFBridgingRelease(CFUUIDCreateString(NULL, uuid));
    CFRelease(uuid);
    return key;
}
static CGDirectDisplayID resolveDisplay(const char *display) {
    if (!display || !*display) return CGMainDisplayID();
    CFUUIDRef uuid = CFUUIDCreateFromString(NULL, (__bridge CFStringRef)@(display));
    if (!uuid) return kCGNullDirectDisplay;
    CGDirectDisplayID found = CGDisplayGetDisplayIDFromUUID(uuid);
    CFRelease(uuid);
    return CGDisplayIsActive(found) ? found : kCGNullDirectDisplay;
}
bool rs_mac_mode(const char *key, uint32_t *width, uint32_t *height, uint32_t *hz) {
    @autoreleasepool {
        CGDirectDisplayID display = resolveDisplay(key);
        if (!display) return false;
        CGDisplayModeRef mode = CGDisplayCopyDisplayMode(display);
        if (!mode) return false;
        *width = (uint32_t)CGDisplayModeGetPixelWidth(mode);
        *height = (uint32_t)CGDisplayModeGetPixelHeight(mode);
        double refresh = CGDisplayModeGetRefreshRate(mode);
        CGDisplayModeRelease(mode);
        if (!refresh) {
            CVDisplayLinkRef link = NULL;
            if (CVDisplayLinkCreateWithCGDisplay(display, &link) == kCVReturnSuccess) {
                CVTime period = CVDisplayLinkGetNominalOutputVideoRefreshPeriod(link);
                if (!(period.flags & kCVTimeIsIndefinite) && period.timeValue > 0)
                    refresh = (double)period.timeScale / period.timeValue;
                CVDisplayLinkRelease(link);
            }
        }
        *hz = (uint32_t)lrint(refresh);
        return true;
    }
}

static OSStatus createEncoder(uint32_t width, uint32_t height, uint32_t fps, uint32_t bitrate,
        OSType pixelFormat, CFStringRef matrix, VTCompressionSessionRef *session) {
    NSDictionary *spec = @{
        (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES,
        (__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl:@YES
    };
    NSDictionary *input = @{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(pixelFormat)};
    OSStatus status = VTCompressionSessionCreate(NULL, width, height, kCMVideoCodecType_H264,
        (__bridge CFDictionaryRef)spec, (__bridge CFDictionaryRef)input, NULL, NULL, NULL, session);
    if (status != noErr) return status;
    NSDictionary *options = @{
        (__bridge NSString *)kVTCompressionPropertyKey_RealTime:@YES,
        (__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate:@(bitrate),
        (__bridge NSString *)kVTCompressionPropertyKey_ExpectedFrameRate:@(fps),
        (__bridge NSString *)kVTCompressionPropertyKey_ColorPrimaries:(__bridge NSString *)kCVImageBufferColorPrimaries_ITU_R_709_2,
        (__bridge NSString *)kVTCompressionPropertyKey_TransferFunction:(__bridge NSString *)kCVImageBufferTransferFunction_ITU_R_709_2,
        (__bridge NSString *)kVTCompressionPropertyKey_YCbCrMatrix:(__bridge NSString *)matrix
    };
    status = VTSessionSetProperties(*session,(__bridge CFDictionaryRef)options);
    if (status != noErr) return status;
    // Moonlight H.264 SPS fixup expects a single reference picture.
    status = VTSessionSetProperty(*session,kVTCompressionPropertyKey_ReferenceBufferCount,(__bridge CFNumberRef)@1);
    if (status != noErr && status != kVTPropertyNotSupportedErr) return status;
    // Each picture leaves as soon as it is encoded: no reordering, no held frames, and
    // speed before quality. An encoder that lacks one of these keeps its default.
    VTSessionSetProperty(*session,kVTCompressionPropertyKey_AllowFrameReordering,kCFBooleanFalse);
    VTSessionSetProperty(*session,kVTCompressionPropertyKey_MaxFrameDelayCount,(__bridge CFNumberRef)@0);
    VTSessionSetProperty(*session,kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,kCFBooleanTrue);
    return VTCompressionSessionPrepareToEncodeFrames(*session);
}
bool rs_mac_probe_h264(void) {
    @autoreleasepool {
        VTCompressionSessionRef trial = NULL;
        OSStatus status = createEncoder(1280,720,60,10000000,kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVImageBufferYCbCrMatrix_ITU_R_709_2,&trial);
        if (trial) {
            VTCompressionSessionInvalidate(trial);
            CFRelease(trial);
        }
        return status == noErr;
    }
}

char *rs_mac_capabilities(void) {
    @autoreleasepool {
        NSMutableArray *displays = [NSMutableArray array];
        uint32_t count = 0;
        if (CGGetActiveDisplayList(0, NULL, &count) == kCGErrorSuccess && count) {
            NSMutableData *storage = [NSMutableData dataWithLength:sizeof(CGDirectDisplayID)*count];
            CGDirectDisplayID *ids = storage.mutableBytes;
            if (CGGetActiveDisplayList(count, ids, &count) == kCGErrorSuccess) {
                for (uint32_t i = 0; i < count; ++i) {
                    NSString *key = displayKey(ids[i]);
                    if (!key) continue;
                    NSString *kind = CGDisplayIsBuiltin(ids[i]) ? @"Встроенный дисплей" : @"Монитор";
                    NSString *name = [NSString stringWithFormat:@"%@ %u · %zu×%zu", kind, i+1,
                        CGDisplayPixelsWide(ids[i]), CGDisplayPixelsHigh(ids[i])];
                    [displays addObject:@{@"id":key, @"name":name}];
                }
            }
        }
        NSDictionary *info = @{@"displays": displays,
            @"capture": @(CGPreflightScreenCaptureAccess()), @"input": @(AXIsProcessTrusted())};
        NSData *json = [NSJSONSerialization dataWithJSONObject:info options:0 error:NULL];
        return json ? strndup(json.bytes, json.length) : NULL;
    }
}
void rs_mac_free(char *value) { free(value); }

static void appendNAL(NSMutableData *output, const uint8_t *nal, size_t length) {
    const uint8_t prefix[] = {0, 0, 0, 1};
    [output appendBytes:prefix length:sizeof(prefix)];
    [output appendBytes:nal length:length];
}
// VideoToolbox emits length-prefixed AVC; Moonlight's elementary stream needs Annex B.
static NSData *annexB(CMSampleBufferRef sample, bool *key) {
    if (!sample || !CMSampleBufferDataIsReady(sample)) return nil;
    CMFormatDescriptionRef format = CMSampleBufferGetFormatDescription(sample);
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
    if (!format || !block) return nil;
    size_t sets = 0;
    int prefixSize = 0;
    if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, 0, NULL, NULL,
            &sets, &prefixSize) != noErr || prefixSize < 1 || prefixSize > 4) return nil;
    size_t total = CMBlockBufferGetDataLength(block);
    char *ptr = NULL;
    size_t contiguous = 0;
    __attribute__((objc_precise_lifetime)) NSMutableData *copy = nil;
    if (CMBlockBufferGetDataPointer(block, 0, &contiguous, NULL, &ptr) != noErr || contiguous < total) {
        copy = [NSMutableData dataWithLength:total];
        if (CMBlockBufferCopyDataBytes(block, 0, total, copy.mutableBytes) != noErr) return nil;
        ptr = copy.mutableBytes;
    }
    const uint8_t *bytes = (uint8_t *)ptr;
    NSMutableData *result = [NSMutableData dataWithCapacity:total+128];
    for (size_t pos = 0; pos < total;) {
        if (total-pos < (size_t)prefixSize) return nil;
        size_t length = 0;
        for (int i = 0; i < prefixSize; ++i) length = (length<<8) | bytes[pos++];
        if (!length || length > total-pos) return nil;
        if ((bytes[pos]&31) == 5 && !*key) {
            *key = true;
            for (size_t i = 0; i < sets; ++i) {
                const uint8_t *set;
                size_t len;
                if (CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, i, &set, &len,
                        NULL, NULL) != noErr) return nil;
                appendNAL(result, set, len);
            }
        }
        appendNAL(result, bytes+pos, length);
        pos += length;
    }
    return result;
}

// Input is serialized by the host; media callbacks may arrive on separate queues.
#include "input.inc"

typedef struct {
    unsigned epoch;
    bool black, fresh;
    CMTime captured;
} RSFrameContext;

@interface RSMacStream : NSObject <SCStreamOutput, SCStreamDelegate> {
@public
    void *_io;
    CGDirectDisplayID _display;
    RSInput _input;
    SCStream *_stream;
    VTCompressionSessionRef _encoder;
    CVPixelBufferRef _latest, _blackFrame;
    dispatch_queue_t _videoQueue, _audioQueue;
    dispatch_source_t _clock;
    dispatch_semaphore_t _firstFrame;
    atomic_bool _stopped, _audioWarned;
    os_unfair_lock _publication;
    bool _forceIDR, _awaitKey;
    unsigned _screenEpoch, _blackDeliveredEpoch;
    bool _fresh, _blank;
    size_t _width, _height;
    CMTime _capturedAt;
    uint32_t _fps;
    OSType _pixelFormat;
    CFStringRef _matrix;
    // Pictures handed to VideoToolbox and not yet returned. One at a time: a second
    // would only wait inside the encoder and age.
    atomic_int _inFlight;
    // A tick came while a picture was in flight; it runs when the picture returns.
    bool _pendingTick;
    id<NSObject> _activity;
}
- (void)tick;
- (void)rearmClock;
- (void)pictureReturned;
- (void)close;
- (void)advanceScreenPhase;
- (void)publishEncodedFrame:(NSData *)bytes keyframe:(bool)key status:(OSStatus)status
        dropped:(bool)dropped context:(RSFrameContext)frame;
- (void)consumeSample:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type;
@end

static NSDictionary *attachment(CMSampleBufferRef sample) {
    NSArray *list = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
    return list.firstObject;
}

static CVPixelBufferRef blackFrame(size_t width, size_t height, OSType format) {
    CVPixelBufferRef frame = NULL;
    NSDictionary *attrs = @{(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
    if (CVPixelBufferCreate(NULL, width, height, format, (__bridge CFDictionaryRef)attrs, &frame) != kCVReturnSuccess)
        return NULL;
    if (CVPixelBufferLockBaseAddress(frame, 0) != kCVReturnSuccess) {
        CVPixelBufferRelease(frame);
        return NULL;
    }
    for (size_t plane = 0; plane < 2; ++plane) {
        size_t bytes = CVPixelBufferGetBytesPerRowOfPlane(frame, plane) * CVPixelBufferGetHeightOfPlane(frame, plane);
        uint8_t value = plane ? 128 : (format == kCVPixelFormatType_420YpCbCr8BiPlanarFullRange ? 0 : 16);
        memset(CVPixelBufferGetBaseAddressOfPlane(frame, plane), value, bytes);
    }
    CVPixelBufferUnlockBaseAddress(frame, 0);
    return frame;
}
@implementation RSMacStream
- (instancetype)init {
    self = [super init];
    if (self) _publication = OS_UNFAIR_LOCK_INIT;
    return self;
}
- (void)dealloc {
    if (_io) rs_mac_release_io(_io);
}
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    if (!atomic_load(&_stopped)) rs_mac_error(_io, error.localizedDescription.UTF8String, false);
}
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample
        ofType:(SCStreamOutputType)type {
    [self consumeSample:sample ofType:type];
}
- (void)consumeSample:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    @autoreleasepool {
        if (atomic_load(&_stopped) || !CMSampleBufferIsValid(sample)) return;
        if (type == SCStreamOutputTypeScreen) {
            NSDictionary *info = attachment(sample);
            NSNumber *state = info[SCStreamFrameInfoStatus];
            CVPixelBufferRef image = CMSampleBufferGetImageBuffer(sample);
            if (state && state.integerValue == SCFrameStatusBlank) {
                if (_blank) return;
                _blank = true;
                [self advanceScreenPhase];
                if (_latest) { CVPixelBufferRelease(_latest); _latest = NULL; }
                if (_blackFrame) CVPixelBufferRelease(_blackFrame);
                _blackFrame = blackFrame(_width, _height, _pixelFormat);
                if (!_blackFrame) {
                    rs_mac_error(_io, "Не удалось подготовить чёрный кадр погашенного экрана", false);
                    return;
                }
                CVBufferSetAttachment(_blackFrame, kCVImageBufferYCbCrMatrixKey, _matrix, kCVAttachmentMode_ShouldPropagate);
                _fresh = true;
                _capturedAt = CMClockGetTime(CMClockGetHostTimeClock());
                [self tick];
                [self rearmClock];
                return;
            }
            if (!state || state.integerValue != SCFrameStatusComplete || !image) return;
            _blank = false;
            CFTypeRef reported = CVBufferCopyAttachment(image,kCVImageBufferYCbCrMatrixKey,NULL);
            bool matches = CVPixelBufferGetPixelFormatType(image) == _pixelFormat &&
                (!reported || CFEqual(reported,_matrix));
            if (reported) CFRelease(reported);
            if (!matches) {
                rs_mac_error(_io, "Матрица или диапазон захваченного кадра отличается от запроса Moonlight", false);
                return;
            }
            CVBufferSetAttachment(image,kCVImageBufferColorPrimariesKey,kCVImageBufferColorPrimaries_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
            CVBufferSetAttachment(image,kCVImageBufferTransferFunctionKey,kCVImageBufferTransferFunction_ITU_R_709_2,kCVAttachmentMode_ShouldPropagate);
            CVBufferSetAttachment(image,kCVImageBufferYCbCrMatrixKey,_matrix,kCVAttachmentMode_ShouldPropagate);
            CVPixelBufferRetain(image);
            if (_latest) CVPixelBufferRelease(_latest);
            _latest = image;
            _fresh = true;
            // When the frame was on screen, so the panel's age includes ScreenCaptureKit.
            NSNumber *shown = info[SCStreamFrameInfoDisplayTime];
            _capturedAt = shown ? CMClockMakeHostTimeFromSystemUnits(shown.unsignedLongLongValue)
                                : CMClockGetTime(CMClockGetHostTimeClock());
            // Encode the new picture now instead of at the next tick of a clock that
            // runs at its own phase; ScreenCaptureKit already limits the rate to the
            // stream's. The clock only repeats the picture on a still screen.
            [self tick];
            [self rearmClock];
            return;
        }
        if (type != SCStreamOutputTypeAudio) return;
        CMFormatDescriptionRef description = CMSampleBufferGetFormatDescription(sample);
        if (!description) return;
        const AudioStreamBasicDescription *format = CMAudioFormatDescriptionGetStreamBasicDescription(description);
        CMItemCount frames = CMSampleBufferGetNumSamples(sample);
        if (frames <= 0 || frames > 48000) return;
        if (!format || format->mFormatID != kAudioFormatLinearPCM ||
            !(format->mFormatFlags & kAudioFormatFlagIsFloat) || format->mBitsPerChannel != 32 ||
            format->mChannelsPerFrame != 2 || format->mSampleRate != 48000) {
            if (!atomic_exchange(&_audioWarned, true))
                rs_mac_error(_io, "ScreenCaptureKit вернул неподдерживаемый формат звука", true);
            return;
        }
        struct { UInt32 count; AudioBuffer buffers[2]; } list = {0};
        CMBlockBufferRef retained = NULL;
        if (CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(sample, NULL,
                (AudioBufferList *)&list, sizeof(list), NULL, NULL,
                kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, &retained) != noErr)
            return;
        size_t bytes = (size_t)frames * sizeof(float);
        if (list.count == 1 && list.buffers[0].mData && list.buffers[0].mDataByteSize >= 2*bytes) {
            rs_mac_audio(_io, list.buffers[0].mData, frames);
        } else if (list.count == 2 && list.buffers[0].mData && list.buffers[1].mData &&
                list.buffers[0].mDataByteSize >= bytes && list.buffers[1].mDataByteSize >= bytes) {
            NSMutableData *pcm = [NSMutableData dataWithLength:2*bytes];
            float *out = pcm.mutableBytes, *left = list.buffers[0].mData, *right = list.buffers[1].mData;
            for (CMItemCount i = 0; i < frames; ++i) { out[i*2] = left[i]; out[i*2+1] = right[i]; }
            rs_mac_audio(_io, out, frames);
        }
        if (retained) CFRelease(retained);
    }
}
- (void)advanceScreenPhase {
    // Linearize a capture phase change with delivery from VideoToolbox callbacks.
    os_unfair_lock_lock(&_publication);
    _screenEpoch++;
    _forceIDR = _awaitKey = true;
    os_unfair_lock_unlock(&_publication);
}
- (void)publishEncodedFrame:(NSData *)bytes keyframe:(bool)key status:(OSStatus)status
        dropped:(bool)dropped context:(RSFrameContext)frame {
    CMTime elapsed = CMTimeSubtract(CMClockGetTime(CMClockGetHostTimeClock()), frame.captured);
    uint64_t age = (uint64_t)fmax(0, 1e6*CMTimeGetSeconds(elapsed));
    os_unfair_lock_lock(&_publication);
    if (!atomic_load(&_stopped) && frame.epoch == _screenEpoch) {
        if (status != noErr) {
            rs_mac_error(_io, [[NSString stringWithFormat:@"VideoToolbox: %d",(int)status] UTF8String], false);
        } else if (dropped) {
            // A dropped picture never entered the stream: later ones do not refer to
            // it, so there is nothing to recover with a keyframe.
        } else if (bytes.length && !key && _awaitKey) {
            rs_mac_waiting_for_keyframe(_io);
        } else if (!bytes.length || !rs_mac_video(_io, bytes.bytes, bytes.length, key, frame.fresh, age)) {
            _forceIDR = _awaitKey = true;
        } else if (key) {
            _awaitKey = false;
            if (frame.black) _blackDeliveredEpoch = frame.epoch;
            dispatch_semaphore_signal(_firstFrame);
        }
    }
    os_unfair_lock_unlock(&_publication);
}
- (void)rearmClock {
    if (_clock)
        dispatch_source_set_timer(_clock, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC/_fps),
            NSEC_PER_SEC/_fps, 100000);
}
- (void)tick {
    if (atomic_load(&_stopped) || !rs_mac_can_encode(_io)) return;
    if (atomic_load(&_inFlight) > 0) {
        _pendingTick = true;
        return;
    }
    CVPixelBufferRef retiredBlack = NULL;
    os_unfair_lock_lock(&_publication);
    if (_blackFrame && !_blank && _blackDeliveredEpoch == _screenEpoch) {
        retiredBlack = _blackFrame;
        _blackFrame = NULL;
        _screenEpoch++;
        _forceIDR = _awaitKey = true;
        _fresh = true;
    }
    bool sendingBlack = _blackFrame != NULL;
    CVPixelBufferRef pixels = sendingBlack ? _blackFrame : _latest;
    unsigned epoch = _screenEpoch;
    bool idr = _forceIDR || _awaitKey;
    if (pixels) _forceIDR = false;
    os_unfair_lock_unlock(&_publication);
    if (retiredBlack) CVPixelBufferRelease(retiredBlack);
    if (!pixels) return;
    CMTime tick = CMClockGetTime(CMClockGetHostTimeClock());
    RSFrameContext frame = {.epoch = epoch, .black = sendingBlack, .fresh = _fresh,
        .captured = _fresh ? _capturedAt : tick};
    _fresh = false;
    idr |= rs_mac_wants_keyframe(_io);
    NSDictionary *properties = idr ? @{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame:@YES} : nil;
    atomic_fetch_add(&_inFlight, 1);
    OSStatus code = VTCompressionSessionEncodeFrameWithOutputHandler(_encoder, pixels, tick,
        CMTimeMake(1, _fps), (__bridge CFDictionaryRef)properties, NULL,
        ^(OSStatus status, VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
        @autoreleasepool {
            bool dropped = !sample || (flags & kVTEncodeInfo_FrameDropped);
            bool key = false;
            NSData *bytes = status == noErr && !dropped ? annexB(sample, &key) : nil;
            [self publishEncodedFrame:bytes keyframe:key status:status dropped:dropped context:frame];
            [self pictureReturned];
        }
    });
    if (code != noErr) {
        atomic_fetch_sub(&_inFlight, 1);
        rs_mac_error(_io, [[NSString stringWithFormat:@"Could not encode the frame: %d",(int)code] UTF8String], false);
    }
}
// Called by VideoToolbox. A tick that waited for this picture runs on the video queue.
- (void)pictureReturned {
    if (atomic_fetch_sub(&_inFlight, 1) != 1 || !_videoQueue) return;
    __weak RSMacStream *weak = self;
    dispatch_async(_videoQueue, ^{
        RSMacStream *strong = weak;
        if (strong && strong->_pendingTick) {
            strong->_pendingTick = false;
            [strong tick];
        }
    });
}
- (void)close {
    os_unfair_lock_lock(&_publication);
    bool closing = !atomic_exchange(&_stopped,true);
    os_unfair_lock_unlock(&_publication);
    if (!closing) return;
    rsReleaseInput(&_input);
    if (_activity) { [NSProcessInfo.processInfo endActivity:_activity]; _activity = nil; }
    if (_clock) { dispatch_source_cancel(_clock); _clock = nil; }
    if (_stream) {
        dispatch_semaphore_t ended = dispatch_semaphore_create(0);
        [_stream stopCaptureWithCompletionHandler:^(NSError *error) { (void)error; dispatch_semaphore_signal(ended); }];
        dispatch_semaphore_wait(ended,dispatch_time(DISPATCH_TIME_NOW,2*NSEC_PER_SEC));
        [_stream removeStreamOutput:self type:SCStreamOutputTypeScreen error:NULL];
        [_stream removeStreamOutput:self type:SCStreamOutputTypeAudio error:NULL];
        _stream = nil;
    }
    if (_videoQueue) dispatch_sync(_videoQueue, ^{});
    if (_audioQueue) dispatch_sync(_audioQueue, ^{});
    if (_encoder) {
        VTCompressionSessionCompleteFrames(_encoder,kCMTimeInvalid);
        VTCompressionSessionInvalidate(_encoder);
        CFRelease(_encoder); _encoder = NULL;
    }
    if (_latest) { CVPixelBufferRelease(_latest); _latest = NULL; }
    if (_blackFrame) { CVPixelBufferRelease(_blackFrame); _blackFrame = NULL; }
}
@end

static NSString *waitForStart(RSMacStream *s, dispatch_semaphore_t signal, double seconds, NSString *timeout) {
    CFTimeInterval deadline = NSProcessInfo.processInfo.systemUptime + seconds;
    for (;;) {
        if (rs_mac_cancelled(s->_io)) return @"Connection ended";
        double remaining = deadline - NSProcessInfo.processInfo.systemUptime;
        if (remaining <= 0) return timeout;
        if (!dispatch_semaphore_wait(signal, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(fmin(0.025, remaining) * NSEC_PER_SEC))))
            return rs_mac_cancelled(s->_io) ? @"Connection ended" : nil;
    }
}

static NSString *openStream(RSMacStream *s, const char *id, uint32_t width, uint32_t height,
        uint32_t fps, uint32_t bitrate, bool fullRange, bool rec601) {
    if (!CGPreflightScreenCaptureAccess())
        return @"In the Rustyshine menu on the Mac choose «Allow Screen Recording and Input…», then restart the app";
    if (!AXIsProcessTrusted())
        return @"On the Mac open the Rustyshine menu → «Allow Screen Recording and Input…» and turn on «Accessibility»";
    s->_display = resolveDisplay(id);
    if (!s->_display) return @"The Mac display is unavailable";
    s->_input.capsLock = (CGEventSourceFlagsState(kCGEventSourceStateHIDSystemState) & kCGEventFlagMaskAlphaShift) != 0;
    dispatch_semaphore_t listed = dispatch_semaphore_create(0);
    __block SCShareableContent *content;
    __block NSError *contentError;
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES
        completionHandler:^(SCShareableContent *value,NSError *error) {
        content = value; contentError = error; dispatch_semaphore_signal(listed);
    }];
    NSString *problem = waitForStart(s, listed, 8, @"ScreenCaptureKit did not return the display list");
    if (problem) return problem;
    if (contentError) return contentError.localizedDescription;
    SCDisplay *selected = nil;
    for (SCDisplay *display in content.displays)
        if (display.displayID == s->_display) { selected = display; break; }
    if (!selected) return @"ScreenCaptureKit does not see the selected display";
    s->_pixelFormat = fullRange ? kCVPixelFormatType_420YpCbCr8BiPlanarFullRange : kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    s->_matrix = rec601 ? kCVImageBufferYCbCrMatrix_ITU_R_601_4 : kCVImageBufferYCbCrMatrix_ITU_R_709_2;
    OSStatus status = createEncoder(width,height,fps,bitrate,s->_pixelFormat,s->_matrix,&s->_encoder);
    if (status != noErr) return [NSString stringWithFormat:@"H.264 setup: %d",(int)status];
    s->_fps = fps;
    s->_width = width;
    s->_height = height;
    s->_forceIDR = s->_awaitKey = true;
    s->_firstFrame = dispatch_semaphore_create(0);
    // Capture, encoding and audio run at the user-interactive QoS: on Apple Silicon a
    // default-QoS queue may land on an efficiency core under a busy foreground app.
    dispatch_queue_attr_t interactive = dispatch_queue_attr_make_with_qos_class(
        DISPATCH_QUEUE_SERIAL, QOS_CLASS_USER_INTERACTIVE, 0);
    s->_videoQueue = dispatch_queue_create("rustyshine.mac.video",interactive);
    s->_audioQueue = dispatch_queue_create("rustyshine.mac.audio",interactive);
    // A menu-bar app without a visible window is a candidate for App Nap, which
    // coalesces its timers. The stream is latency-critical work the user started.
    s->_activity = [NSProcessInfo.processInfo
        beginActivityWithOptions:NSActivityUserInitiatedAllowingIdleSystemSleep|NSActivityLatencyCritical
        reason:@"Rustyshine streams this screen"];
    SCStreamConfiguration *config = [SCStreamConfiguration new];
    config.width = width;
    config.height = height;
    double scale = fmin((double)width/selected.width,(double)height/selected.height);
    double w = fmax(2,2*floor(selected.width*scale/2)), h = fmax(2,2*floor(selected.height*scale/2));
    CGRect image = CGRectMake(floor((width-w)/2),floor((height-h)/2),w,h);
    config.destinationRect = image;
    s->_input.imageInStream = CGRectMake(image.origin.x/(width-1),image.origin.y/(height-1),
        (w-1)/(width-1),(h-1)/(height-1));
    config.minimumFrameInterval = CMTimeMake(1,fps);
    config.pixelFormat = s->_pixelFormat;
    // ScreenCaptureKit accepts the CoreGraphics display-stream matrix names, identical
    // to their CoreVideo counterparts. RGB gamut and transfer stay at SDR Rec.709.
    config.colorMatrix = s->_matrix;
    config.colorSpaceName = kCGColorSpaceITUR_709;
    config.queueDepth = 4;
    config.capturesAudio = YES;
    config.sampleRate = 48000;
    config.channelCount = 2;
    config.showsCursor = YES;
    SCContentFilter *filter = [[SCContentFilter alloc] initWithDisplay:selected excludingWindows:@[]];
    s->_stream = [[SCStream alloc] initWithFilter:filter configuration:config delegate:s];
    NSError *err = nil;
    if (![s->_stream addStreamOutput:s type:SCStreamOutputTypeScreen sampleHandlerQueue:s->_videoQueue error:&err] ||
        ![s->_stream addStreamOutput:s type:SCStreamOutputTypeAudio sampleHandlerQueue:s->_audioQueue error:&err])
        return err.localizedDescription ?: @"Could not set up the ScreenCaptureKit streams";
    dispatch_semaphore_t started = dispatch_semaphore_create(0);
    __block NSError *startError;
    [s->_stream startCaptureWithCompletionHandler:^(NSError *e) { startError = e; dispatch_semaphore_signal(started); }];
    problem = waitForStart(s, started, 8, @"Screen capture timed out while starting");
    if (problem) return problem;
    if (startError) return startError.localizedDescription;
    s->_clock = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER,0,DISPATCH_TIMER_STRICT,s->_videoQueue);
    dispatch_source_set_timer(s->_clock,DISPATCH_TIME_NOW,NSEC_PER_SEC/fps,100000);
    __weak RSMacStream *weak = s;
    dispatch_source_set_event_handler(s->_clock, ^{ @autoreleasepool { [weak tick]; } });
    dispatch_resume(s->_clock);
    return waitForStart(s, s->_firstFrame, 4, @"ScreenCaptureKit / VideoToolbox did not produce the first keyframe");
}

void *rs_mac_start(const char *id,uint32_t width,uint32_t height,uint32_t fps,uint32_t bitrate,
        bool fullRange,bool rec601,void *io,char **error) {
    @autoreleasepool {
        RSMacStream *s = [RSMacStream new];
        s->_io = io;
        NSString *problem = openStream(s,id,width,height,fps,bitrate,fullRange,rec601);
        if (problem) { *error = strdup(problem.UTF8String); [s close]; return NULL; }
        return (__bridge_retained void *)s;
    }
}
void rs_mac_stop(void *handle) {
    @autoreleasepool { RSMacStream *s = CFBridgingRelease(handle); [s close]; }
}
void rs_mac_input(void *handle,int kind,int a,int b,int c,int d) {
    @autoreleasepool {
        RSMacStream *s = (__bridge RSMacStream *)handle;
        if (!atomic_load(&s->_stopped)) rsSendInput(&s->_input,s->_display,kind,a,b,c,d);
    }
}
