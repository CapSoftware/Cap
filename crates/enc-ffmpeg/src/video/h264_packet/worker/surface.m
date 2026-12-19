#import <Foundation/Foundation.h>
#import <IOSurface/IOSurface.h>
#import <VideoToolbox/VideoToolbox.h>
#include <mach/mach.h>
#include <malloc/malloc.h>
#include <servers/bootstrap.h>

static const OSType format = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
enum { slots = 3 };

static void release_send(mach_port_t port) {
    if (MACH_PORT_VALID(port)) mach_port_deallocate(mach_task_self(), port);
}

void cap_surface_close(mach_port_t port, bool receiver) {
    if (receiver) {
        mach_port_mod_refs(mach_task_self(), port, MACH_PORT_RIGHT_RECEIVE, -1);
    } else {
        release_send(port);
    }
}

static bool send_port(mach_port_t dest, mach_port_t port, mach_msg_type_name_t kind) {
    mach_msg_header_t header = {
        .msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, kind),
        .msgh_remote_port = dest,
        .msgh_local_port = port,
    };
    return mach_msg(&header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, sizeof(header),
                    0, MACH_PORT_NULL, 500, MACH_PORT_NULL) == MACH_MSG_SUCCESS;
}

static mach_port_t receive_port(mach_port_t port, pid_t expected_pid) {
    struct {
        mach_msg_header_t header;
        mach_msg_audit_trailer_t trailer;
    } msg = {0};
    mach_msg_option_t flags = MACH_RCV_MSG | MACH_RCV_TIMEOUT |
        MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT);
    if (mach_msg(&msg.header, flags, 0, sizeof(msg), port, 2000, MACH_PORT_NULL))
        return MACH_PORT_NULL;
    if (msg.header.msgh_size != sizeof(msg.header) ||
        (msg.header.msgh_bits & MACH_MSGH_BITS_COMPLEX) ||
        MACH_MSGH_BITS_REMOTE(msg.header.msgh_bits) != MACH_MSG_TYPE_PORT_SEND ||
        msg.trailer.msgh_trailer_size < sizeof(msg.trailer) ||
        (pid_t)msg.trailer.msgh_audit.val[5] != expected_pid) {
        mach_msg_destroy(&msg.header);
        return MACH_PORT_NULL;
    }
    return msg.header.msgh_remote_port;
}

mach_port_t cap_surface_listen(const char *name) {
    mach_port_t port = MACH_PORT_NULL;
    if (bootstrap_check_in(bootstrap_port, name, &port)) return MACH_PORT_NULL;
    return port;
}

mach_port_t cap_surface_accept(mach_port_t listener, pid_t child) {
    return receive_port(listener, child);
}

static mach_port_t connect_parent(const char *name) {
    mach_port_t listener = MACH_PORT_NULL, receiver = MACH_PORT_NULL;
    if (bootstrap_look_up(bootstrap_port, name, &listener)) return MACH_PORT_NULL;
    if (!mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &receiver) &&
        !send_port(listener, receiver, MACH_MSG_TYPE_MAKE_SEND)) {
        cap_surface_close(receiver, true);
        receiver = MACH_PORT_NULL;
    }
    release_send(listener);
    return receiver;
}

static bool compatible(CVPixelBufferRef image, size_t width, size_t height) {
    return image && CVPixelBufferGetPixelFormatType(image) == format &&
        CVPixelBufferGetWidth(image) == width && CVPixelBufferGetHeight(image) == height &&
        CVPixelBufferGetIOSurface(image);
}

uint32_t cap_surface_id(CVPixelBufferRef image, uint32_t width, uint32_t height) {
    return compatible(image, width, height) ? IOSurfaceGetID(CVPixelBufferGetIOSurface(image)) : 0;
}

bool cap_surface_send(mach_port_t dest, CVPixelBufferRef image) {
    mach_port_t port = IOSurfaceCreateMachPort(CVPixelBufferGetIOSurface(image));
    if (!MACH_PORT_VALID(port)) return false;
    bool success = send_port(dest, port, MACH_MSG_TYPE_COPY_SEND);
    release_send(port);
    return success;
}

static CVPixelBufferRef make_image(size_t width, size_t height, CVPixelBufferRef src) {
    CVPixelBufferRef image = NULL;
    NSDictionary *attrs = @{(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey: @{}};
    if (CVPixelBufferCreate(NULL, width, height, format, (__bridge CFDictionaryRef)attrs, &image))
        return NULL;
    if (CVPixelBufferLockBaseAddress(image, 0)) {
        CFRelease(image);
        return NULL;
    }
    if (src && (CVPixelBufferGetPixelFormatType(src) != format ||
                CVPixelBufferLockBaseAddress(src, kCVPixelBufferLock_ReadOnly))) {
        CVPixelBufferUnlockBaseAddress(image, 0);
        CFRelease(image);
        return NULL;
    }
    for (size_t plane = 0; plane < 2; ++plane) {
        uint8_t *out = CVPixelBufferGetBaseAddressOfPlane(image, plane);
        size_t stride = CVPixelBufferGetBytesPerRowOfPlane(image, plane);
        size_t rows = CVPixelBufferGetHeightOfPlane(image, plane);
        if (!src || CVPixelBufferGetWidth(src) < width || CVPixelBufferGetHeight(src) < height)
            memset(out, src && !plane ? 16 : 128, stride * rows);
        if (!src) continue;
        const uint8_t *in = CVPixelBufferGetBaseAddressOfPlane(src, plane);
        size_t in_stride = CVPixelBufferGetBytesPerRowOfPlane(src, plane);
        if (!in) {
            CVPixelBufferUnlockBaseAddress(src, kCVPixelBufferLock_ReadOnly);
            CVPixelBufferUnlockBaseAddress(image, 0);
            CFRelease(image);
            return NULL;
        }
        size_t bytes = MIN(width, CVPixelBufferGetWidthOfPlane(src, plane) * (plane + 1));
        rows = MIN(rows, CVPixelBufferGetHeightOfPlane(src, plane));
        for (size_t y = 0; y < rows; ++y)
            memcpy(out + y * stride, in + y * in_stride, MIN(bytes, MIN(in_stride, stride)));
    }
    if (src) CVPixelBufferUnlockBaseAddress(src, kCVPixelBufferLock_ReadOnly);
    CVPixelBufferUnlockBaseAddress(image, 0);
    return image;
}

CMSampleBufferRef cap_surface_copy(CVPixelBufferRef src, uint32_t width, uint32_t height) {
    @autoreleasepool {
        CVPixelBufferRef image = make_image(width, height, src);
        if (!image) return NULL;
        CMVideoFormatDescriptionRef desc = NULL;
        CMSampleBufferRef sample = NULL;
        CMSampleTimingInfo timing = {kCMTimeInvalid, kCMTimeZero, kCMTimeInvalid};
        if (!CMVideoFormatDescriptionCreateForImageBuffer(NULL, image, &desc)) {
            CMSampleBufferCreateReadyWithImageBuffer(NULL, image, desc, &timing, &sample);
            CFRelease(desc);
        }
        CFRelease(image);
        return sample;
    }
}

typedef struct {
    CMSampleBufferRef sample;
    dispatch_semaphore_t ready;
    CMTime pts;
    bool force;
} Ticket;

typedef struct {
    VTCompressionSessionRef session;
    mach_port_t receiver;
    pid_t parent;
    size_t width, height;
    CMTime duration;
    IOSurfaceRef cache[slots];
    Ticket pending[2];
} Encoder;

typedef struct {
    const void *data;
    size_t len;
    const void *header;
    size_t header_len;
    bool key;
} Packet;

static void output(void *context, void *source, OSStatus status,
                   VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    (void)context;
    Ticket *ticket = source;
    if (!status && !(flags & kVTEncodeInfo_FrameDropped) && sample)
        ticket->sample = (CMSampleBufferRef)CFRetain(sample);
    dispatch_semaphore_signal(ticket->ready);
}

static bool submit(Encoder *enc, CVPixelBufferRef image, CMTime pts, bool force, Ticket *ticket) {
    if (ticket->sample) CFRelease(ticket->sample);
    ticket->sample = NULL;
    ticket->pts = pts;
    ticket->force = force;
    NSDictionary *props = force ? @{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame: @YES} : nil;
    return !VTCompressionSessionEncodeFrame(enc->session, image, pts, enc->duration,
            (__bridge CFDictionaryRef)props, ticket, NULL);
}

bool cap_surface_receive(Encoder *enc, bool index, Packet *packet) {
    Ticket *ticket = &enc->pending[index];
    if (dispatch_semaphore_wait(ticket->ready, dispatch_time(DISPATCH_TIME_NOW, 2 * NSEC_PER_SEC)) ||
        !ticket->sample || CMTimeCompare(CMSampleBufferGetPresentationTimeStamp(ticket->sample), ticket->pts))
        return false;
    CMBlockBufferRef block = CMSampleBufferGetDataBuffer(ticket->sample);
    char *bytes = NULL;
    size_t contiguous = 0;
    if (!block || CMBlockBufferGetDataPointer(block, 0, &contiguous, &packet->len, &bytes) ||
        contiguous != packet->len) return false;
    packet->data = bytes;
    CFArrayRef attachments = CMSampleBufferGetSampleAttachmentsArray(ticket->sample, false);
    packet->key = !attachments || !CFArrayGetCount(attachments) ||
        !CFDictionaryContainsKey(CFArrayGetValueAtIndex(attachments, 0), kCMSampleAttachmentKey_NotSync);
    if (ticket->force && !packet->key) return false;
    if (packet->key) {
        CMFormatDescriptionRef desc = CMSampleBufferGetFormatDescription(ticket->sample);
        CFDictionaryRef atoms = CMFormatDescriptionGetExtension(desc,
            kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms);
        CFDataRef header = atoms ? CFDictionaryGetValue(atoms, CFSTR("avcC")) : NULL;
        if (!header || CFGetTypeID(header) != CFDataGetTypeID()) return false;
        packet->header = CFDataGetBytePtr(header);
        packet->header_len = CFDataGetLength(header);
    }
    return true;
}

void cap_surface_destroy(Encoder *enc) {
    if (enc->session) {
        VTCompressionSessionInvalidate(enc->session);
        CFRelease(enc->session);
    }
    for (size_t i = 0; i < 2; ++i) {
        if (enc->pending[i].sample) CFRelease(enc->pending[i].sample);
        enc->pending[i].ready = nil;
    }
    for (size_t i = 0; i < slots; ++i)
        if (enc->cache[i]) CFRelease(enc->cache[i]);
    if (enc->receiver) cap_surface_close(enc->receiver, true);
    free(enc);
}

static bool prepare(Encoder *enc, size_t bitrate, Packet *packet) {
    double fps = 1.0 / CMTimeGetSeconds(enc->duration);
    // Above 1080p60, normal rate control can fall behind even with two frames in flight.
    NSDictionary *spec = @{
        (__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: @YES,
        (__bridge NSString *)kVTVideoEncoderSpecification_EnableLowLatencyRateControl:
            @(enc->width * enc->height * fps > 1920 * 1080 * 60),
    };
    if (VTCompressionSessionCreate(NULL, (int32_t)enc->width, (int32_t)enc->height,
        kCMVideoCodecType_H264, (__bridge CFDictionaryRef)spec, NULL, NULL,
        output, enc, &enc->session)) return false;
    NSDictionary *settings = @{
        (__bridge NSString *)kVTCompressionPropertyKey_RealTime: @YES,
        (__bridge NSString *)kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: @YES,
        (__bridge NSString *)kVTCompressionPropertyKey_AllowFrameReordering: @NO,
        (__bridge NSString *)kVTCompressionPropertyKey_ProfileLevel: (__bridge NSString *)kVTProfileLevel_H264_Main_AutoLevel,
        (__bridge NSString *)kVTCompressionPropertyKey_ColorPrimaries: (__bridge NSString *)kCVImageBufferColorPrimaries_ITU_R_709_2,
        (__bridge NSString *)kVTCompressionPropertyKey_YCbCrMatrix: (__bridge NSString *)kCVImageBufferYCbCrMatrix_ITU_R_709_2,
        (__bridge NSString *)kVTCompressionPropertyKey_TransferFunction: (__bridge NSString *)kCVImageBufferTransferFunction_ITU_R_709_2,
        (__bridge NSString *)kVTCompressionPropertyKey_ExpectedFrameRate: @(fps),
        (__bridge NSString *)kVTCompressionPropertyKey_AverageBitRate: @(bitrate),
        (__bridge NSString *)kVTCompressionPropertyKey_DataRateLimits: @[@(bitrate * 3 / 16), @1],
        // Match FFmpeg's recording GOP. With a two-second GOP, one early keyframe can double a DASH fragment.
        (__bridge NSString *)kVTCompressionPropertyKey_MaxKeyFrameInterval: @12,
        (__bridge NSString *)kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: @2,
    };
    if (VTSessionSetProperties(enc->session, (__bridge CFDictionaryRef)settings) ||
        VTCompressionSessionPrepareToEncodeFrames(enc->session)) return false;
    CVPixelBufferRef gray = make_image(enc->width, enc->height, NULL);
    if (!gray) return false;
    bool ok = submit(enc, gray, CMTimeSubtract(kCMTimeZero, enc->duration), true, &enc->pending[0]) &&
        cap_surface_receive(enc, false, packet);
    CFRelease(gray);
    return ok;
}

Encoder *cap_surface_open(const char *name, uint32_t width, uint32_t height,
                          int32_t num, int32_t den, size_t bitrate, Packet *packet) {
    @autoreleasepool {
        Encoder *enc = calloc(1, sizeof(*enc));
        if (!enc) return NULL;
        for (size_t i = 0; i < 2; ++i)
            enc->pending[i].ready = dispatch_semaphore_create(0);
        enc->parent = getppid();
        enc->receiver = connect_parent(name);
        enc->width = width;
        enc->height = height;
        enc->duration = CMTimeMake(den, num);
        if (!enc->receiver || !prepare(enc, bitrate, packet)) {
            cap_surface_destroy(enc);
            return NULL;
        }
        return enc;
    }
}

void cap_surface_release_scratch(void) {
    malloc_zone_pressure_relief(NULL, 0);
}

bool cap_surface_submit(Encoder *enc, uint8_t request, int64_t pts, int32_t scale,
                        bool first, bool slot) {
    @autoreleasepool {
        size_t index = request & 0x7f;
        if (index > slots || (index == slots && !(request & 0x80))) return false;
        IOSurfaceRef surface = index < slots ? enc->cache[index] : NULL;
        if (request & 0x80) {
            mach_port_t port = receive_port(enc->receiver, enc->parent);
            if (!MACH_PORT_VALID(port)) return false;
            surface = IOSurfaceLookupFromMachPort(port);
            release_send(port);
            if (!surface) return false;
            if (index < slots) {
                if (enc->cache[index]) CFRelease(enc->cache[index]);
                enc->cache[index] = surface;
            }
        }
        // Holding the CVPixelBuffer in this cache would stop ScreenCaptureKit recycling it.
        CVPixelBufferRef image = NULL;
        if (!surface) return false;
        CVReturn status = CVPixelBufferCreateWithIOSurface(NULL, surface, NULL, &image);
        if (index == slots) CFRelease(surface);
        if (status) return false;
        bool ok = compatible(image, enc->width, enc->height) &&
            submit(enc, image, CMTimeMake(pts, scale), first, &enc->pending[slot]);
        CFRelease(image);
        return ok;
    }
}
