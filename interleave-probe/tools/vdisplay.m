// vdisplay: create CGVirtualDisplays and arrange them; they live until this process exits.
// usage: vdisplay [--solo] [--keep-main] WxH@S:X,Y ...
//   --solo       the existing displays mirror the first virtual display (a single-display layout)
//   W x H        size in points; S = 1 or 2 (2 = HiDPI, pixels = 2x points); X,Y origin in points
//   the first virtual display goes to 0,0 (main) unless --keep-main, where X,Y are relative to the existing main display
#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#include <signal.h>
@interface CGVirtualDisplayDescriptor : NSObject
@property (retain, nonatomic) dispatch_queue_t queue;
@property (retain, nonatomic) NSString *name;
@property (nonatomic) unsigned int maxPixelsWide;
@property (nonatomic) unsigned int maxPixelsHigh;
@property (nonatomic) CGSize sizeInMillimeters;
@property (nonatomic) unsigned int productID;
@property (nonatomic) unsigned int vendorID;
@property (nonatomic) unsigned int serialNum;
@property (copy, nonatomic) void (^terminationHandler)(id, id);
@end
@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)width height:(unsigned int)height refreshRate:(double)refreshRate;
@end
@interface CGVirtualDisplaySettings : NSObject
@property (nonatomic) unsigned int hiDPI;
@property (retain, nonatomic) NSArray *modes;
@end
@interface CGVirtualDisplay : NSObject
@property (readonly, nonatomic) unsigned int displayID;
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)descriptor;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)settings;
@end
static void list(void) {
  CGDirectDisplayID ids[16]; uint32_t n = 0; CGGetActiveDisplayList(16, ids, &n);
  for (uint32_t i = 0; i < n; i++) {
    CGRect b = CGDisplayBounds(ids[i]); CGDisplayModeRef m = CGDisplayCopyDisplayMode(ids[i]);
    printf("display %u main=%d mirrorOf=%u bounds=%.0f,%.0f %.0fx%.0f pixels=%zux%zu\n", ids[i], CGDisplayIsMain(ids[i]), CGDisplayMirrorsDisplay(ids[i]),
      b.origin.x, b.origin.y, b.size.width, b.size.height, m ? CGDisplayModeGetPixelWidth(m) : 0, m ? CGDisplayModeGetPixelHeight(m) : 0);
    if (m) CGDisplayModeRelease(m);
  }
  fflush(stdout);
}
static volatile sig_atomic_t stop = 0;
static void onsig(int s) { stop = 1; }
int main(int argc, const char **argv) {
  @autoreleasepool {
    BOOL solo = NO, keep = NO; NSMutableArray *specs = [NSMutableArray array];
    for (int i = 1; i < argc; i++) { NSString *a = @(argv[i]);
      if ([a isEqual:@"--solo"]) solo = YES; else if ([a isEqual:@"--keep-main"]) keep = YES; else [specs addObject:a]; }
    if (specs.count == 0) { list(); return 0; }
    CGDirectDisplayID old[16]; uint32_t nold = 0; CGGetActiveDisplayList(16, old, &nold);
    NSMutableArray *displays = [NSMutableArray array]; NSMutableArray *origins = [NSMutableArray array];
    int k = 0;
    for (NSString *s in specs) {
      unsigned w, h, sc; int x, y;
      if (sscanf(s.UTF8String, "%ux%u@%u:%d,%d", &w, &h, &sc, &x, &y) != 5) { fprintf(stderr, "bad spec %s\n", s.UTF8String); return 2; }
      CGVirtualDisplayDescriptor *d = [CGVirtualDisplayDescriptor new];
      d.queue = dispatch_get_main_queue(); d.name = [NSString stringWithFormat:@"Parity VD %d", k];
      d.maxPixelsWide = w * sc; d.maxPixelsHigh = h * sc;
      d.sizeInMillimeters = CGSizeMake(w * sc * 0.2, h * sc * 0.2);
      d.productID = 0x1234 + k; d.vendorID = 0x3456; d.serialNum = 0x1000 + k;
      d.terminationHandler = ^(id a, id b) { fprintf(stderr, "display terminated\n"); };
      CGVirtualDisplay *vd = [[CGVirtualDisplay alloc] initWithDescriptor:d];
      if (!vd) { fprintf(stderr, "CGVirtualDisplay init failed for %s\n", s.UTF8String); return 3; }
      CGVirtualDisplaySettings *st = [CGVirtualDisplaySettings new];
      st.hiDPI = sc > 1 ? 1 : 0;
      st.modes = @[[[CGVirtualDisplayMode alloc] initWithWidth:(sc > 1 ? w : w) height:(sc > 1 ? h : h) refreshRate:60]];
      if (![vd applySettings:st]) { fprintf(stderr, "applySettings failed for %s\n", s.UTF8String); return 4; }
      printf("created %u for %s\n", vd.displayID, s.UTF8String);
      [displays addObject:vd]; [origins addObject:@[@(x), @(y)]]; k++;
    }
    // let WindowServer bring them up
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 2.5, false);
    CGDisplayConfigRef cfg; CGBeginDisplayConfiguration(&cfg);
    for (NSUInteger i = 0; i < displays.count; i++) {
      CGVirtualDisplay *vd = displays[i]; int x = [origins[i][0] intValue], y = [origins[i][1] intValue];
      if (i == 0 && !keep) { x = 0; y = 0; }
      // a HiDPI mode: pick the mode whose point size matches the spec
      CFArrayRef modes = CGDisplayCopyAllDisplayModes(vd.displayID, (__bridge CFDictionaryRef)@{(__bridge NSString *)kCGDisplayShowDuplicateLowResolutionModes: @YES});
      NSString *s = specs[i]; unsigned w, h, sc; int xx, yy; sscanf(s.UTF8String, "%ux%u@%u:%d,%d", &w, &h, &sc, &xx, &yy);
      for (CFIndex m = 0; modes && m < CFArrayGetCount(modes); m++) {
        CGDisplayModeRef md = (CGDisplayModeRef)CFArrayGetValueAtIndex(modes, m);
        if (CGDisplayModeGetWidth(md) == w && CGDisplayModeGetHeight(md) == h && CGDisplayModeGetPixelWidth(md) == w * sc) { CGConfigureDisplayWithDisplayMode(cfg, vd.displayID, md, NULL); break; }
      }
      if (modes) CFRelease(modes);
      CGConfigureDisplayOrigin(cfg, vd.displayID, x, y);
    }
    if (solo) for (uint32_t i = 0; i < nold; i++) CGConfigureDisplayMirrorOfDisplay(cfg, old[i], ((CGVirtualDisplay *)displays[0]).displayID);
    else if (!keep) for (uint32_t i = 0; i < nold; i++) { CGRect b = CGDisplayBounds(old[i]); (void)b; }
    CGError e = CGCompleteDisplayConfiguration(cfg, kCGConfigureForAppOnly);
    printf("configure: %d\n", e);
    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 2.0, false);
    list();
    signal(SIGTERM, onsig); signal(SIGINT, onsig);
    while (!stop) CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.5, false);
    printf("exiting, displays released\n");
  }
  return 0;
}
