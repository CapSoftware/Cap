#import <CoreImage/CoreImage.h>
#import <Foundation/Foundation.h>
#import <ImageIO/ImageIO.h>
#import <ScreenCaptureKit/ScreenCaptureKit.h>

bool cap_hdr_screenshot_supported(void) {
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
    if (@available(macOS 26.0, *)) {
        Class configClass = NSClassFromString(@"SCScreenshotConfiguration");
        Class managerClass = NSClassFromString(@"SCScreenshotManager");
        return configClass != Nil
            && managerClass != Nil
            && [managerClass respondsToSelector:@selector(captureScreenshotWithFilter:configuration:completionHandler:)];
    }
#endif
    return false;
}

bool cap_capture_hdr_screenshot(SCContentFilter *filter, CGRect area,
                               CFDataRef *png, CFDataRef *heic) {
#if __MAC_OS_X_VERSION_MAX_ALLOWED >= 260000
    if (@available(macOS 26.0, *)) {
        @autoreleasepool {
            // Resolve macOS 26/14 ScreenCaptureKit classes at runtime: macOS 26 SDK headers
            // place a stray semicolon after API_AVAILABLE(macos(26.0)) on SCScreenshotConfiguration,
            // causing clang to emit a strong dyld import that aborts launch on macOS 15 and older.
            Class configClass = NSClassFromString(@"SCScreenshotConfiguration");
            Class managerClass = NSClassFromString(@"SCScreenshotManager");
            if (!configClass || !managerClass
                || ![managerClass respondsToSelector:@selector(captureScreenshotWithFilter:configuration:completionHandler:)]) {
                return false;
            }
            SCScreenshotConfiguration *config = [configClass new];
            if (!config) return false;
            config.showsCursor = NO;
            config.ignoreShadows = YES;
            config.includeChildWindows = NO;
            config.displayIntent = SCScreenshotDisplayIntentCanonical;
            config.dynamicRange = SCScreenshotDynamicRangeSDRAndHDR;
            CGSize size = filter.contentRect.size;
            if (!CGRectIsNull(area)) {
                if (CGRectIsEmpty(area)) return false;
                config.sourceRect = area;
                size = area.size;
            }
            config.width = lround(size.width * filter.pointPixelScale);
            config.height = lround(size.height * filter.pointPixelScale);
            if (config.width <= 0 || config.height <= 0) return false;

            dispatch_semaphore_t finished = dispatch_semaphore_create(0);
            __block SCScreenshotOutput *capture;
            [managerClass captureScreenshotWithFilter:filter
                                        configuration:config
                                    completionHandler:^(SCScreenshotOutput *output, NSError *error) {
                if (!error) capture = output;
                dispatch_semaphore_signal(finished);
            }];
            if (dispatch_semaphore_wait(finished, dispatch_time(DISPATCH_TIME_NOW, 3 * NSEC_PER_SEC)))
                return false;
            if (!capture.sdrImage) return false;

            CIContext *context = [CIContext context];
            CGColorSpaceRef srgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
            NSData *standard = [context PNGRepresentationOfImage:[CIImage imageWithCGImage:capture.sdrImage]
                                                          format:kCIFormatRGBA8
                                                      colorSpace:srgb
                                                         options:@{}];
            CGColorSpaceRelease(srgb);

            if (!standard.length) return false;
            *png = CFBridgingRetain(standard);
            *heic = NULL;
            if (!capture.hdrImage) return true;

            // ImageIO can silently tone-map extended sRGB to SDR even with an ISO HDR encode request.
            CGColorSpaceRef pq = CGColorSpaceCreateWithName(kCGColorSpaceITUR_2100_PQ);
            NSData *original = [context HEIF10RepresentationOfImage:[CIImage imageWithCGImage:capture.hdrImage]
                                                         colorSpace:pq
                                                            options:@{(__bridge NSString *)kCGImageDestinationLossyCompressionQuality: @1.0}
                                                              error:NULL];
            CGColorSpaceRelease(pq);
            if (original.length) *heic = CFBridgingRetain(original);
            return true;
        }
    }
#endif
    return false;
}
