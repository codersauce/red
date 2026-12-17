// Test process only. AppKit events never go to another application. Observe
// the drawable at submission: Rune can acquire before taking the new scene.
#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#import <mach/mach.h>
#import <mach/mach_time.h>
#import <objc/runtime.h>
#import <stdatomic.h>
#import <unistd.h>

static _Atomic uint64_t painted = UINT64_MAX;
static _Atomic uint64_t draws;
static _Atomic bool started;
static BOOL sendingScriptedEvent;
static BOOL fullscreen;
static __weak CAMetalLayer *productLayer;
// A separate visual smoke test can read back our own texture. This
// changes framebufferOnly and is never enabled during measurements.
static const char *snapshotPath;
static void snapshot(id<MTLCommandBuffer> cmd, id<CAMetalDrawable> d) {
  if (atomic_load(&painted) != 8)
    return;
  static dispatch_once_t capture;
  dispatch_once(&capture, ^{
    id<MTLTexture> t = d.texture;
    NSUInteger w = t.width, h = t.height, row = (4 * w + 255) & ~255;
    if (t.pixelFormat != MTLPixelFormatBGRA8Unorm &&
        t.pixelFormat != MTLPixelFormatBGRA8Unorm_sRGB) {
      fprintf(stderr, "unsupported format %lu\n", (unsigned long)t.pixelFormat);
      return;
    }
    id<MTLBuffer> buf =
        [cmd.device newBufferWithLength:row * h
                                options:MTLResourceStorageModeShared];
    id<MTLBlitCommandEncoder> blit = [cmd blitCommandEncoder];
    [blit copyFromTexture:t
                     sourceSlice:0
                     sourceLevel:0
                    sourceOrigin:MTLOriginMake(0, 0, 0)
                      sourceSize:MTLSizeMake(w, h, 1)
                        toBuffer:buf
               destinationOffset:0
          destinationBytesPerRow:row
        destinationBytesPerImage:row * h];
    [blit endEncoding];
    [cmd addCompletedHandler:^(id<MTLCommandBuffer> _) {
      CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
      CGContextRef ctx = CGBitmapContextCreate(
          buf.contents, w, h, 8, row, cs,
          kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst);
      CGImageRef image = CGBitmapContextCreateImage(ctx);
      NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithCGImage:image];
      NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG
                                      properties:@{}];
      [png writeToFile:[NSString stringWithUTF8String:snapshotPath]
            atomically:YES];
      CGImageRelease(image);
      CGContextRelease(ctx);
      CGColorSpaceRelease(cs);
    }];
  });
}
double observe_now(void) { return CACurrentMediaTime(); }

static void watch(id<MTLDrawable> drawable) {
  uint64_t seq = atomic_load(&painted);
  uint64_t draw = atomic_fetch_add(&draws, 1);
  double queued = observe_now();
  [drawable addPresentedHandler:^(id<MTLDrawable> d) {
    fprintf(stderr, "P %llu %llu %.9f %.9f\n", draw, seq, queued,
            d.presentedTime);
  }];
}

// wgpu 25 submits the render pass and presents in separate command buffers.
// Associate the final render submit between acquisition and present with the
// next drawable ID. Completion callbacks may arrive out of order.
static _Thread_local BOOL acquired;
static _Thread_local BOOL presenting;
static void traceMetalWork(Class cls) {
  SEL sel = @selector(commit);
  Method m = class_getInstanceMethod(cls, sel);
  void (*original)(id, SEL) = (void *)method_getImplementation(m);
  method_setImplementation(
      m, imp_implementationWithBlock(^(id<MTLCommandBuffer> buffer) {
        uint64_t draw = atomic_load(&draws);
        const char *stage = NULL;
        if (acquired &&
            [buffer.label isEqualToString:@"(wgpu internal) Signal"]) {
          stage = "render";
        } else if (presenting && draw > 0 &&
                   [buffer.label isEqualToString:@"(wgpu internal) Present"]) {
          stage = "present";
          draw--;
          presenting = NO;
        }
        if (stage) {
          double commit = observe_now();
          [buffer addCompletedHandler:^(id<MTLCommandBuffer> completed) {
            double callback = observe_now();
            fprintf(stderr, "G %llu %s %.9f %.9f %.9f %.9f\n", draw, stage,
                    commit, completed.GPUStartTime, completed.GPUEndTime,
                    callback);
          }];
        }
        original(buffer, sel);
      }));
}

static void watchMetal(void) {
  id<MTLDevice> device = MTLCreateSystemDefaultDevice();
  id<MTLCommandQueue> queue = [device newCommandQueue];
  id<MTLCommandBuffer> cmd = [queue commandBuffer];
  if (getenv("LAB_METAL_TIMING"))
    traceMetalWork(object_getClass(cmd));
  SEL sel = @selector(presentDrawable:);
  Method m = class_getInstanceMethod(object_getClass(cmd), sel);
  void (*orig)(id, SEL, id) = (void *)method_getImplementation(m);
  method_setImplementation(
      m, imp_implementationWithBlock(^(id obj, id<MTLDrawable> d) {
        if (snapshotPath)
          snapshot(obj, (id<CAMetalDrawable>)d);
        acquired = NO;
        presenting = YES;
        watch(d);
        orig(obj, sel, d);
      }));
  SEL next = @selector(nextDrawable);
  Method get = class_getInstanceMethod(CAMetalLayer.class, next);
  id (*acquire)(id, SEL) = (void *)method_getImplementation(get);
  method_setImplementation(
      get, imp_implementationWithBlock(^id(CAMetalLayer *layer) {
        if (snapshotPath)
          layer.framebufferOnly = NO;
        double a = observe_now();
        id<CAMetalDrawable> drawable = acquire(layer, next);
        acquired = drawable != nil;
        double b = observe_now();
        if (!drawable)
          return nil;
        static dispatch_once_t once;
        dispatch_once(&once, ^{
          productLayer = layer;
          fprintf(stderr, "L %.0f %.0f %lu %d\n", layer.drawableSize.width,
                  layer.drawableSize.height,
                  (unsigned long)layer.maximumDrawableCount,
                  layer.displaySyncEnabled);
          // Some integrations present directly in a Core Animation transaction.
          SEL present = @selector(present);
          Method pm =
              class_getInstanceMethod(object_getClass(drawable), present);
          void (*direct)(id, SEL) = (void *)method_getImplementation(pm);
          method_setImplementation(
              pm, imp_implementationWithBlock(^(id<MTLDrawable> d) {
                if (NSThread.isMainThread)
                  watch(d);
                direct(d, present);
              }));
        });
        fprintf(stderr, "A %.9f %.9f\n", a, b);
        return drawable;
      }));
}

static void resources(const char *tag) {
  struct task_vm_info info = {0};
  mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
  task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&info, &count);
  fprintf(stderr, "M %s %.9f %.9f %llu %llu\n", tag, observe_now(),
          clock_gettime_nsec_np(CLOCK_PROCESS_CPUTIME_ID) / 1e9,
          (uint64_t)info.phys_footprint, (uint64_t)info.resident_size);
}

static unsigned short code(char ch) {
  switch (ch) {
  case 'h':
    return 4;
  case 'l':
    return 37;
  case 'j':
    return 38;
  case 'k':
    return 40;
  case 'i':
    return 34;
  case 'a':
    return 0;
  case 'x':
    return 7;
  default:
    abort();
  }
}
// Absolute deadlines keep time spent sending one key from delaying the next.
// Schedule only within each phase; explicit pauses between phases still apply.
static double due;
static BOOL fixedCadence;
static dispatch_source_t strictTimer;
static dispatch_semaphore_t tick;

// A late wake can turn two scheduled motion keys into one burst. Use
// strict deadlines only in the opt-in, short-lived benchmark process.
static void startStrictTimer(void) {
  tick = dispatch_semaphore_create(0);
  strictTimer = dispatch_source_create(
      DISPATCH_SOURCE_TYPE_TIMER, 0, DISPATCH_TIMER_STRICT,
      dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0));
  dispatch_source_set_event_handler(strictTimer, ^{
    dispatch_semaphore_signal(tick);
  });
  dispatch_activate(strictTimer);
  fprintf(stderr, "TIMER strict\n");
}

static void waitForDeadline(double deadline) {
  if (strictTimer) {
    double remaining = deadline - observe_now();
    if (remaining <= 0)
      return;
    dispatch_source_set_timer(
        strictTimer, dispatch_time(DISPATCH_TIME_NOW, (int64_t)(remaining * 1e9)),
        DISPATCH_TIME_FOREVER, 0);
    dispatch_semaphore_wait(tick, DISPATCH_TIME_FOREVER);
  }
  // Dispatch timers can fire early. Preserve the same lower bound.
  mach_timebase_info_data_t scale;
  mach_timebase_info(&scale);
  uint64_t now = mach_absolute_time();
  double remaining = deadline - observe_now();
  if (remaining > 0)
    mach_wait_until(now +
                    (uint64_t)(remaining * 1e9 * scale.denom / scale.numer));
}

static void issue(const char *name, int index, char ch, int n, int delay) {
  if (fixedCadence && index == 0)
    due = observe_now();
  // Use a real NSEvent through NSApplication on the main thread. The
  // timestamp begins before sendEvent, independent of each UI framework.
  dispatch_sync(dispatch_get_main_queue(), ^{
    NSWindow *w = NSApp.keyWindow;
    if (!w || !NSApp.active || w.contentView.bounds.size.width < 500 ||
        (fullscreen && !(w.styleMask & NSWindowStyleMaskFullScreen))) {
      fprintf(stderr, "NO_WINDOW\n");
      _exit(3);
    }
    static int seq;
    seq += n;
    if (fixedCadence)
      fprintf(stderr, "DUE %d %.9f\n", seq, due);
    NSString *s = [NSString stringWithFormat:@"%c", ch];
    fprintf(stderr, "E %d %s %d %c %d %.9f %d\n", seq, name, index, ch, n,
            observe_now(), w.keyWindow);
    for (int i = 0; i < n; i++) {
      for (int down = 1; down >= 0; down--) {
        NSEvent *e = [NSEvent
                       keyEventWithType:down ? NSEventTypeKeyDown
                                             : NSEventTypeKeyUp
                               location:NSZeroPoint
                          modifierFlags:0
                              timestamp:NSProcessInfo.processInfo.systemUptime
                           windowNumber:w.windowNumber
                                context:nil
                             characters:s
            charactersIgnoringModifiers:s
                              isARepeat:NO
                                keyCode:code(ch)];
        sendingScriptedEvent = YES;
        [NSApp sendEvent:e];
        sendingScriptedEvent = NO;
      }
    }
  });
  if (fixedCadence) {
    due += delay / 1000.;
    waitForDeadline(due);
  } else {
    usleep(delay * 1000);
  }
}

// Use the ordinary macOS transition. Keep both transitions outside the
// measured phases and record the actual drawable after the resize settles.
static void toggleFullscreen(BOOL enter) {
  dispatch_sync(dispatch_get_main_queue(), ^{
    NSWindow *w = NSApp.keyWindow;
    if (!w || !NSApp.active ||
        ((w.styleMask & NSWindowStyleMaskFullScreen) != 0) == enter) {
      fprintf(stderr, "UNEXPECTED_WINDOW_STATE\n");
      _exit(3);
    }
    [w toggleFullScreen:nil];
  });
  usleep(1200000);
  dispatch_sync(dispatch_get_main_queue(), ^{
    NSWindow *w = NSApp.keyWindow;
    if (!w || !NSApp.active ||
        ((w.styleMask & NSWindowStyleMaskFullScreen) != 0) != enter) {
      fprintf(stderr, "INCOMPLETE_TRANSITION\n");
      _exit(3);
    }
    if (enter) {
      CAMetalLayer *layer = productLayer;
      CGSize size = [w.contentView convertRectToBacking:w.contentView.bounds].size;
      if (!layer || !CGSizeEqualToSize(size, layer.drawableSize)) {
        fprintf(stderr, "UNEXPECTED_DRAWABLE_SIZE\n");
        _exit(3);
      }
      fprintf(stderr, "FULL %.0f %.0f %.2f %ld %d\n", size.width,
              size.height, w.backingScaleFactor, (long)w.screen.maximumFramesPerSecond,
              layer.displaySyncEnabled);
    }
  });
}

static void script(void) {
  if (fixedCadence && getenv("LAB_STRICT_TIMER"))
    startStrictTimer();
  int n = getenv("LAB_SMOKE") ? 6 : 60;
  usleep(1250000);
  if (snapshotPath) {
    const char *steps = "lhjjixax";
    for (int i = 0; i < 8; i++)
      issue("capture", i, steps[i], 1, 50);
    usleep(500000);
    _exit(access(snapshotPath, R_OK) == 0 ? 0 : 4);
  }
  if (fullscreen)
    toggleFullscreen(YES);
  resources("idle");
  usleep(n == 6 ? 200000 : 2000000);
  resources("active");
  if (getenv("LAB_ANIMATE")) {
    for (int i = 0; i < 40; i++)
      issue("warm", i, 'j', 1, 20);
    for (int i = 0; i < 48; i++)
      issue("animation", i, 'j', 1, 56);
    usleep(1200000);
    resources("end");
    fprintf(stderr, "END %.9f\n", observe_now());
    _exit(0);
  }
  BOOL typing = getenv("LAB_TYPING") != NULL;
  if (typing) {
    fprintf(stderr, "TYPING 240 40\n");
  } else {
    for (int i = 0; i < n + 10; i++)
      issue("move", i, i % 2 ? 'h' : 'l', 1, 40);
    for (int i = 0; i < n + 40; i++)
      issue("scroll", i, 'j', 1, 40);
    for (int i = 0; i < n + 10; i++)
      issue("fast", i, 'j', 1, 8);
    usleep(250000);
  }
  issue("insert", 0, 'i', 1, 100);
  for (int i = 0; i < (typing ? 240 : n) + 10; i++)
    issue("type", i, i % 2 ? 'a' : 'x', 1, 40);
  for (int i = 0; i < (typing ? 40 : n / 3) + 2; i++)
    issue("paced", i, i % 2 ? 'x' : 'a', 1, 125);
  if (!typing) {
    for (int i = 0; i < n / 3 + 2; i++)
      issue("burst", i, i % 2 ? 'a' : 'x', 8, 75);
  }
  resources("end");
  usleep(600000);
  if (fullscreen)
    toggleFullscreen(NO);
  fprintf(stderr, "END %.9f\n", observe_now());
  _exit(0);
}

void observe_paint(uint64_t seq) {
  atomic_store(&painted, seq);
  fprintf(stderr, "U %llu %.9f\n", seq, observe_now());
  if (!atomic_exchange(&started, true) && !getenv("LAB_MANUAL"))
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
      script();
    });
}

void observe_init(void) {
  if (!getenv("LAB_MANUAL")) {
    if (!getenv("LAB_FOREGROUND")) {
      fprintf(stderr, "Scripted windows require LAB_FOREGROUND.\n");
      _exit(2);
    }
    // Only the scripted events sent synchronously below belong to the run.
    // Reject accidental keystrokes without reading or logging their contents.
    [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown |
                                                  NSEventMaskKeyUp
                                          handler:^NSEvent *(NSEvent *event) {
                                            return sendingScriptedEvent ? event
                                                                        : nil;
                                          }];
  }
  fullscreen = getenv("LAB_FULLSCREEN") != NULL;
  fixedCadence = getenv("LAB_FIXED_CADENCE") != NULL;
  snapshotPath = getenv("LAB_CAPTURE");
  double begin = observe_now();
  fprintf(stderr, "B %.9f\n", begin);
  @autoreleasepool {
    watchMetal();
  }
}
