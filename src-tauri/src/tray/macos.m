// AppKit presentation for the status items owned by Tauri. The view has no
// access to the vault or to SSH. All actions go through the Rust menu handler.
#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include <stdbool.h>
#include <string.h>

typedef void (*TXAction)(const char *);
static NSImage *frames[6];
static char presentationKey;
static __weak NSWindow *mainWindow;
static bool glassEnabled;
static NSNotificationName const appearanceChanged = @"TXWindowAppearanceChanged";

@interface TXSidebarButton : NSButton
@property TXAction navigate;
@end

@implementation TXSidebarButton
- (void)toggleSidebar:(id)sender {
    if (!self.window.attachedSheet && !self.hidden) self.navigate("toggle-sidebar");
}
@end

uint8_t tx_sidebar_update(NSWindow *window, const char *label, bool blocked, TXAction action) {
    NSView *host = window.contentView;
    if (!host || !NSThread.isMainThread) return 0;
    mainWindow = window;
    static char sidebarKey;
    TXSidebarButton *button = objc_getAssociatedObject(window, &sidebarKey);
    if (!button) {
        NSImage *icon = [NSImage imageWithSystemSymbolName:@"sidebar.left" accessibilityDescription:nil];
        if (!icon) return 0;
        // A full-width native toolbar intercepts events meant for the web
        // search field. Keep only the always-visible control above the webview.
        window.toolbarStyle = NSWindowToolbarStyleUnified;
        button = [[TXSidebarButton alloc] initWithFrame:NSZeroRect];
        button.image = [icon imageWithSymbolConfiguration:
            [NSImageSymbolConfiguration configurationWithPointSize:16 weight:NSFontWeightRegular]];
        button.imagePosition = NSImageOnly;
        button.bordered = NO;
        button.bezelStyle = NSBezelStyleToolbar;
        button.navigate = action;
        button.target = button;
        button.action = @selector(toggleSidebar:);
        button.translatesAutoresizingMaskIntoConstraints = NO;
        [host addSubview:button positioned:NSWindowAbove relativeTo:nil];
        NSButton *zoom = [window standardWindowButton:NSWindowZoomButton];
        NSRect lights = zoom ? [host convertRect:zoom.bounds fromView:zoom] : NSZeroRect;
        CGFloat left = MAX(88, MIN(96, NSMaxX(lights) + 12));
        [NSLayoutConstraint activateConstraints:@[
            [button.leadingAnchor constraintEqualToAnchor:host.leadingAnchor constant:left],
            [button.centerYAnchor constraintEqualToAnchor:host.topAnchor constant:26],
            [button.widthAnchor constraintEqualToConstant:28],
            [button.heightAnchor constraintEqualToConstant:28],
        ]];
        objc_setAssociatedObject(window, &sidebarKey, button, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    button.accessibilityLabel = [NSString stringWithUTF8String:label];
    button.toolTip = [button.accessibilityLabel stringByAppendingString:@" · ⌃⌘S"];
    button.hidden = blocked;
    NSInteger mode = [NSUserDefaults.standardUserDefaults integerForKey:@"NSTableViewDefaultSizeMode"];
    return mode == 1 || mode == 3 ? (uint8_t)mode : 2;
}

void tx_desktop_appearance(NSWindow *window, uint8_t theme, bool glass) {
    mainWindow = window;
    glassEnabled = glass;
    NSApp.appearance = theme == 1 ? [NSAppearance appearanceNamed:NSAppearanceNameAqua]
                     : theme == 2 ? [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua] : nil;
    [NSNotificationCenter.defaultCenter postNotificationName:appearanceChanged object:nil];
}

char *tx_build_number(void) {
    @autoreleasepool {
        NSString *value = [NSBundle.mainBundle objectForInfoDictionaryKey:@"CFBundleVersion"];
        return [value isKindOfClass:NSString.class] ? strdup(value.UTF8String) : NULL;
    }
}

void tx_desktop_focus(NSWindow *window) {
    // The change from accessory to regular takes a run loop turn to reach
    // WindowServer. Never steal the key window from a newly opened sheet.
    dispatch_async(dispatch_get_main_queue(), ^{
        if (!window.isVisible || window.isMiniaturized || window.attachedSheet) return;
        if (NSApp.keyWindow && NSApp.keyWindow != window) return;
        [NSApp activate];
        [window makeKeyAndOrderFront:nil];
    });
}

bool tx_close_auxiliary_window(void) {
    NSWindow *key = NSApp.keyWindow;
    if (!key || !mainWindow || key == mainWindow) return false;
    if (!key.isSheet && [key styleMask] & NSWindowStyleMaskClosable) [key performClose:nil];
    return true;
}

extern BOOL tx_attach_paste_preview(NSAlert *alert, NSDictionary *paste);

void tx_native_alert(NSWindow *window, const void *bytes, size_t size, void *context,
                     void (*complete)(void *, bool)) {
    NSData *data = [NSData dataWithBytes:bytes length:size];
    NSDictionary *payload = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (!payload) { complete(context, false); return; }
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = payload[@"title"];
    alert.informativeText = payload[@"body"];
    NSButton *primary = [alert addButtonWithTitle:payload[@"label"]];
    primary.hasDestructiveAction = [payload[@"danger"] boolValue];
    if ([payload[@"cancel"] isKindOfClass:NSString.class]) {
        NSButton *cancel = [alert addButtonWithTitle:payload[@"cancel"]];
        cancel.keyEquivalent = @"\e";
    }
    NSWindow *parent = window.isVisible && !window.isMiniaturized ? window : nil;
    if ([payload[@"paste"] isKindOfClass:NSDictionary.class] &&
        (!parent || parent.attachedSheet || !tx_attach_paste_preview(alert, payload[@"paste"]))) {
        complete(context, false);
        return;
    }
    while (parent.attachedSheet) parent = parent.attachedSheet;
    void (^finish)(NSModalResponse) = ^(NSModalResponse answer) {
        complete(context, answer == NSAlertFirstButtonReturn);
    };
    if (parent) {
        [alert beginSheetModalForWindow:parent completionHandler:finish];
    } else {
        [NSApp activate];
        finish([alert runModal]);
    }
}

bool tx_tray_prefers_chinese(void) {
    return [NSLocale.preferredLanguages.firstObject hasPrefix:@"zh"];
}

void tx_tray_main(NSStatusItem *item) {
    NSImage *icon = [NSImage imageWithSystemSymbolName:@"apple.terminal" accessibilityDescription:@"TamioX"]
        ?: [NSImage imageWithSystemSymbolName:@"terminal" accessibilityDescription:@"TamioX"];
    if (icon) {
        NSImageSymbolConfiguration *style = [NSImageSymbolConfiguration configurationWithPointSize:15 weight:NSFontWeightMedium];
        item.button.image = [icon imageWithSymbolConfiguration:style];
    }
}

bool tx_tray_terminal_icon(uint8_t *data, size_t size) {
    NSImage *image = [NSImage imageWithSystemSymbolName:@"terminal" accessibilityDescription:nil];
    if (!image || !data || size != 32 * 32 * 4) return false;
    NSBitmapImageRep *bitmap = [[NSBitmapImageRep alloc]
        initWithBitmapDataPlanes:NULL pixelsWide:32 pixelsHigh:32 bitsPerSample:8 samplesPerPixel:4
        hasAlpha:YES isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:128 bitsPerPixel:32];
    NSGraphicsContext *context = [NSGraphicsContext graphicsContextWithBitmapImageRep:bitmap];
    if (!context) return false;
    [NSGraphicsContext saveGraphicsState];
    NSGraphicsContext.currentContext = context;
    [image drawInRect:NSMakeRect(0, 3, 32, 26)];
    [NSGraphicsContext restoreGraphicsState];
    memcpy(data, bitmap.bitmapData, size);
    return true;
}

void tx_tray_frame(size_t index, const void *bytes, size_t size) {
    if (index >= 6) return;
    NSImage *image = [[NSImage alloc] initWithData:[NSData dataWithBytes:bytes length:size]];
    image.template = YES;
    image.size = NSMakeSize(28, 18);
    frames[index] = image;
}

static double number(id value) {
    return [value isKindOfClass:NSNumber.class] ? [value doubleValue] : 0;
}

static NSColor *adaptive(unsigned light, unsigned dark) {
    return [NSColor colorWithName:nil dynamicProvider:^NSColor *(NSAppearance *appearance) {
        BOOL isDark = [[appearance bestMatchFromAppearancesWithNames:@[NSAppearanceNameDarkAqua,
            NSAppearanceNameAqua]] isEqual:NSAppearanceNameDarkAqua];
        unsigned rgba = isDark ? dark : light;
        return [NSColor colorWithSRGBRed:(rgba >> 24) / 255.0 green:((rgba >> 16) & 255) / 255.0
                                    blue:((rgba >> 8) & 255) / 255.0 alpha:(rgba & 255) / 255.0];
    }];
}

static NSString *loadSummary(NSDictionary *reading) {
    NSString *load = reading[@"loadSummary"];
    if (![reading[@"uptime"] isKindOfClass:NSNumber.class]) return load;
    static NSDateComponentsFormatter *formatter;
    if (!formatter) {
        formatter = [[NSDateComponentsFormatter alloc] init];
        formatter.allowedUnits = NSCalendarUnitDay | NSCalendarUnitHour | NSCalendarUnitMinute;
        formatter.unitsStyle = NSDateComponentsFormatterUnitsStyleAbbreviated;
        formatter.maximumUnitCount = 2;
    }
    double secs = number(reading[@"uptime"]);
    NSString *uptime = secs > 0 ? [formatter stringFromTimeInterval:secs] : nil;
    return [NSString stringWithFormat:@"%@%@up %@", load, load.length ? @"   ·   " : @"", uptime ?: @"—"];
}

static void arc(NSPoint center, double start, double end, NSColor *color) {
    NSBezierPath *path = [NSBezierPath bezierPath];
    path.lineWidth = 4;
    path.lineCapStyle = NSLineCapStyleRound;
    [path appendBezierPathWithArcWithCenter:center radius:18 startAngle:start endAngle:end clockwise:NO];
    [color setStroke];
    [path stroke];
}

static void caption(NSString *text, NSRect rect, NSFont *font, NSColor *color) {
    NSMutableParagraphStyle *style = [[NSMutableParagraphStyle alloc] init];
    style.alignment = NSTextAlignmentCenter;
    [text drawInRect:rect withAttributes:@{NSFontAttributeName:font, NSForegroundColorAttributeName:color,
                                           NSParagraphStyleAttributeName:style}];
}

@interface TXMetricView : NSView
@property (strong) NSDictionary *state;
@end

@implementation TXMetricView
- (BOOL)isFlipped { return YES; }

- (void)drawRect:(NSRect)dirty {
    NSDictionary *reading = self.state[@"reading"], *labels = self.state[@"labels"];
    NSFont *font = [NSFont systemFontOfSize:11 weight:NSFontWeightMedium];
    NSColor *secondary = glassEnabled ? adaptive(0x44474eff, 0xc6c8ceff) : adaptive(0x5f6168ff, 0xa1a3aaff);
    NSColor *success = adaptive(0x24a148ff, 0x34d158ff);
    NSBezierPath *card = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds, .5, .5) xRadius:10 yRadius:10];
    [(glassEnabled ? adaptive(0xffffff8c, 0xffffff12) : adaptive(0xffffffff, 0x26272bff)) setFill];
    [card fill];
    [(glassEnabled ? adaptive(0xffffffcc, 0xffffff1c) : NSColor.separatorColor) setStroke];
    card.lineWidth = .5;
    [card stroke];
    for (NSUInteger i = 0; i < 3; i++) {
        NSNumber *value = reading[@"gauges"][i];
        double percent = fmax(0, fmin(100, number(value)));
        NSPoint center = NSMakePoint(65 + 109 * i, 36);
        arc(center, -90, 270, NSColor.quaternaryLabelColor);
        if (i == 1 && number(reading[@"cache"]) > 0) {
            double cached = fmin(100, percent + number(reading[@"cache"]));
            arc(center, -90, -90 + 3.6 * cached, NSColor.tertiaryLabelColor);
        }
        if (percent > 0) {
            NSColor *color = percent >= 90 ? adaptive(0xd93025ff, 0xff6961ff) :
                percent >= 75 ? adaptive(0xa86400ff, 0xffb340ff) : success;
            arc(center, -90, -90 + 3.6 * percent, color);
        }
        NSString *text = value == (id)NSNull.null ? @"—" : [NSString stringWithFormat:@"%.0f%%", percent];
        caption(text, NSMakeRect(center.x - 30, 30, 60, 16),
                [NSFont monospacedDigitSystemFontOfSize:10 weight:NSFontWeightSemibold], secondary);
        caption(labels[@"gauges"][i], NSMakeRect(center.x - 45, 60, 90, 18), font, secondary);
    }
    [loadSummary(reading) drawInRect:NSMakeRect(16, 86, 316, 30)
        withAttributes:@{NSFontAttributeName:[NSFont systemFontOfSize:11], NSForegroundColorAttributeName:secondary}];
    [[reading[@"rates"] componentsJoinedByString:@"   "] drawInRect:NSMakeRect(16, 119, 316, 20)
        withAttributes:@{NSFontAttributeName:[NSFont monospacedDigitSystemFontOfSize:12 weight:NSFontWeightRegular],
                         NSForegroundColorAttributeName:NSColor.labelColor}];
    for (NSUInteger i = 0; i < 2; i++) {
        NSArray *curve = self.state[@"curves"][i];
        if (curve.count < 2) continue;
        CGFloat left = 16 + i * 164;
        NSColor *color = i == 0 ? success : adaptive(0x4b49c8ff, 0x8583ffff);
        NSBezierPath *path = [NSBezierPath bezierPath];
        path.lineWidth = 1.7;
        path.lineJoinStyle = NSLineJoinStyleRound;
        path.lineCapStyle = NSLineCapStyleRound;
        const CGFloat bottom = 190, height = 44;
        for (NSUInteger j = 0; j < curve.count; j++) {
            NSPoint point = NSMakePoint(left + j * 152.0 / (curve.count - 1),
                                        bottom - 1.5 - (height - 3) * number(curve[j]));
            if (j == 0) [path moveToPoint:point];
            else [path lineToPoint:point];
        }
        NSBezierPath *fill = [path copy];
        [fill lineToPoint:NSMakePoint(left + 152, bottom)];
        [fill lineToPoint:NSMakePoint(left, bottom)];
        [fill closePath];
        NSGradient *gradient = [[NSGradient alloc] initWithStartingColor:[color colorWithAlphaComponent:.22]
                                                           endingColor:[color colorWithAlphaComponent:.01]];
        [gradient drawInBezierPath:fill angle:90];
        [color setStroke];
        [path stroke];
    }
}
@end

@interface TXPin : NSObject <NSPopoverDelegate>
@property (weak) NSStatusItem *item;
@property TXAction action;
@property (strong) TXMetricView *metrics;
@property (strong) NSPopover *popover;
@property (strong) NSTextField *name, *address, *status;
@property (strong) NSButton *remove, *terminal, *monitor, *open;
@property (strong) NSTimer *timer;
@property (strong) id outsideClicks;
@property NSUInteger frame;
@end

@implementation TXPin
- (void)dealloc {
    [_timer invalidate];
    [NSNotificationCenter.defaultCenter removeObserver:self];
    [NSWorkspace.sharedWorkspace.notificationCenter removeObserver:self];
    if (_outsideClicks) [NSEvent removeMonitor:_outsideClicks];
    _popover.delegate = nil;
    [_popover close];
}

- (void)refreshAppearance:(NSNotification *)note {
    self.popover.appearance = NSApp.appearance ?: NSApp.effectiveAppearance;
    self.metrics.needsDisplay = YES;
}

- (void)refreshMotion:(NSNotification *)note {
    [self setPace:number(self.metrics.state[@"interval"]) / 1000];
}

- (void)popoverWillShow:(NSNotification *)note {
    [self refreshAppearance:note];
}

- (void)popoverDidShow:(NSNotification *)note {
    __weak TXPin *weakSelf = self;
    self.outsideClicks = [NSEvent addGlobalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown
        handler:^(NSEvent *event) {
            (void)event;
            [weakSelf.popover performClose:nil];
        }];
}

- (void)popoverDidClose:(NSNotification *)note {
    if (self.outsideClicks) [NSEvent removeMonitor:self.outsideClicks];
    self.outsideClicks = nil;
    // Clicking another application must never bring this one forward.
    dispatch_async(dispatch_get_main_queue(), ^{
        if (NSApp.isActive && !NSApp.keyWindow && mainWindow.isVisible &&
            !mainWindow.isMiniaturized && !mainWindow.attachedSheet) [mainWindow makeKeyWindow];
    });
}

- (void)click:(NSButton *)sender {
    [self.popover performClose:nil];
    NSString *server = self.metrics.state[@"server"][@"id"];
    NSString *action = sender == self.terminal ? @"host:" : sender == self.monitor ? @"monitor:" :
        sender == self.remove ? @"unpin:" : nil;
    self.action((action ? [action stringByAppendingString:server] : @"open").UTF8String);
}

- (NSButton *)button:(NSString *)symbol {
    NSButton *button = [NSButton buttonWithTitle:@"" target:self action:@selector(click:)];
    button.controlSize = NSControlSizeSmall;
    if (symbol) {
        button.image = [NSImage imageWithSystemSymbolName:symbol accessibilityDescription:nil];
        button.imagePosition = NSImageLeading;
    }
    return button;
}

- (instancetype)init {
    if (!(self = [super init])) return nil;
    NSViewController *controller = [[NSViewController alloc] init];
    NSVisualEffectView *view = [[NSVisualEffectView alloc] initWithFrame:NSMakeRect(0, 0, 380, 480)];
    view.material = NSVisualEffectMaterialUnderWindowBackground;
    view.blendingMode = NSVisualEffectBlendingModeBehindWindow;
    view.state = NSVisualEffectStateInactive;
    controller.view = view;
    _name = [NSTextField labelWithString:@""];
    _name.font = [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold];
    _address = [NSTextField labelWithString:@""];
    _address.textColor = NSColor.secondaryLabelColor;
    _address.font = [NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular];
    _name.lineBreakMode = _address.lineBreakMode = NSLineBreakByTruncatingTail;
    for (NSTextField *label in @[_name, _address]) {
        [label setContentCompressionResistancePriority:NSLayoutPriorityDefaultLow forOrientation:NSLayoutConstraintOrientationHorizontal];
    }
    NSStackView *title = [NSStackView stackViewWithViews:@[_name, _address]];
    title.orientation = NSUserInterfaceLayoutOrientationVertical;
    title.alignment = NSLayoutAttributeLeading;
    title.spacing = 1;
    _remove = [self button:@"xmark"];
    _remove.bordered = NO;
    _remove.imagePosition = NSImageOnly;
    _metrics = [[TXMetricView alloc] initWithFrame:NSZeroRect];
    _status = [NSTextField wrappingLabelWithString:@""];
    _status.alignment = NSTextAlignmentCenter;
    _status.textColor = NSColor.secondaryLabelColor;
    _status.preferredMaxLayoutWidth = 348;
    _terminal = [self button:@"terminal"];
    _monitor = [self button:@"waveform.path.ecg"];
    _open = [self button:nil];
    _open.bezelColor = adaptive(0x4b49c8ff, 0x5e5ce6ff);
    NSView *space = [[NSView alloc] initWithFrame:NSZeroRect];
    NSStackView *footer = [NSStackView stackViewWithViews:@[_terminal, _monitor, space, _open]];
    footer.orientation = NSUserInterfaceLayoutOrientationHorizontal;
    footer.alignment = NSLayoutAttributeCenterY;
    footer.spacing = 8;
    NSBox *top = [[NSBox alloc] init], *bottom = [[NSBox alloc] init];
    top.boxType = bottom.boxType = NSBoxSeparator;
    for (NSView *child in @[title, _remove, top, _metrics, _status, bottom, footer]) {
        child.translatesAutoresizingMaskIntoConstraints = NO;
        [view addSubview:child];
    }
    [NSLayoutConstraint activateConstraints:@[
        [title.leadingAnchor constraintEqualToAnchor:view.leadingAnchor constant:16],
        [title.trailingAnchor constraintEqualToAnchor:_remove.leadingAnchor constant:-8],
        [title.topAnchor constraintEqualToAnchor:view.topAnchor constant:12],
        [_remove.trailingAnchor constraintEqualToAnchor:view.trailingAnchor constant:-16],
        [_remove.centerYAnchor constraintEqualToAnchor:title.centerYAnchor],
        [_remove.widthAnchor constraintEqualToConstant:24],
        [_remove.heightAnchor constraintEqualToConstant:24],
        [top.topAnchor constraintEqualToAnchor:title.bottomAnchor constant:12],
        [top.leadingAnchor constraintEqualToAnchor:view.leadingAnchor],
        [top.trailingAnchor constraintEqualToAnchor:view.trailingAnchor],
        [top.heightAnchor constraintEqualToConstant:1],
        [_metrics.topAnchor constraintEqualToAnchor:top.bottomAnchor constant:16],
        [_metrics.leadingAnchor constraintEqualToAnchor:view.leadingAnchor constant:16],
        [_metrics.trailingAnchor constraintEqualToAnchor:view.trailingAnchor constant:-16],
        [_metrics.heightAnchor constraintEqualToConstant:206],
        [_status.centerXAnchor constraintEqualToAnchor:view.centerXAnchor],
        [_status.centerYAnchor constraintEqualToAnchor:view.centerYAnchor],
        [_status.widthAnchor constraintLessThanOrEqualToAnchor:view.widthAnchor constant:-32],
        [bottom.leadingAnchor constraintEqualToAnchor:view.leadingAnchor],
        [bottom.trailingAnchor constraintEqualToAnchor:view.trailingAnchor],
        [bottom.bottomAnchor constraintEqualToAnchor:footer.topAnchor constant:-12],
        [bottom.heightAnchor constraintEqualToConstant:1],
        [footer.leadingAnchor constraintEqualToAnchor:view.leadingAnchor constant:16],
        [footer.trailingAnchor constraintEqualToAnchor:view.trailingAnchor constant:-16],
        [footer.bottomAnchor constraintEqualToAnchor:view.bottomAnchor constant:-12],
    ]];
    _popover = [[NSPopover alloc] init];
    _popover.behavior = NSPopoverBehaviorTransient;
    _popover.delegate = self;
    _popover.contentViewController = controller;
    _popover.contentSize = view.frame.size;
    [NSNotificationCenter.defaultCenter addObserver:self selector:@selector(refreshAppearance:)
        name:appearanceChanged object:nil];
    [NSWorkspace.sharedWorkspace.notificationCenter addObserver:self selector:@selector(refreshMotion:)
        name:NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification object:nil];
    return self;
}

- (void)setPace:(NSTimeInterval)pace {
    BOOL reduced = NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion;
    if (pace > 0 && !reduced && self.timer.timeInterval == pace) return;
    [self.timer invalidate];
    self.timer = nil;
    self.item.button.image = pace > 0 ? frames[self.frame] : frames[5];
    if (pace <= 0 || reduced) return;
    __weak TXPin *weakSelf = self;
    self.timer = [NSTimer timerWithTimeInterval:pace repeats:YES block:^(NSTimer *timer) {
        TXPin *pin = weakSelf;
        if (!pin) { [timer invalidate]; return; }
        pin.frame = (pin.frame + 1) % 5;
        pin.item.button.image = frames[pin.frame];
    }];
    [NSRunLoop.mainRunLoop addTimer:self.timer forMode:NSRunLoopCommonModes];
}

- (void)update:(NSDictionary *)state {
    NSDictionary *server = state[@"server"], *labels = state[@"labels"], *reading = state[@"reading"];
    self.name.toolTip = self.name.stringValue = server[@"name"];
    self.address.toolTip = self.address.stringValue = server[@"address"];
    self.address.hidden = !self.address.stringValue.length;
    self.status.stringValue = reading[@"status"];
    self.status.hidden = !self.status.stringValue.length;
    self.metrics.hidden = !self.status.hidden;
    self.remove.toolTip = labels[@"unpin"];
    self.remove.accessibilityLabel = labels[@"unpin"];
    self.terminal.title = labels[@"terminal"];
    self.monitor.title = labels[@"monitor"];
    self.open.title = labels[@"open"];
    self.popover.appearance = [state[@"theme"] isEqual:@"dark"] ? [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua]
        : [state[@"theme"] isEqual:@"light"] ? [NSAppearance appearanceNamed:NSAppearanceNameAqua] : NSApp.effectiveAppearance;
    NSArray *traffic = reading[@"traffic"];
    BOOL hasRates = [traffic[0] isKindOfClass:NSNumber.class] || [traffic[1] isKindOfClass:NSNumber.class];
    self.metrics.state = state;
    self.metrics.needsDisplay = YES;
    NSMutableArray *summary = [NSMutableArray array];
    if ([reading[@"status"] length]) {
        [summary addObject:reading[@"status"]];
    } else {
        for (NSUInteger i = 0; i < 3; i++) {
            NSNumber *value = reading[@"gauges"][i];
            if (value != (id)NSNull.null)
                [summary addObject:[NSString stringWithFormat:@"%@ %.0f%%", labels[@"gauges"][i], number(value)]];
        }
        [summary addObject:reading[@"detail"]];
        [summary addObjectsFromArray:reading[@"rates"]];
    }
    self.metrics.accessibilityElement = YES;
    self.metrics.accessibilityRole = NSAccessibilityGroupRole;
    self.metrics.accessibilityLabel = [summary componentsJoinedByString:@", "];
    self.metrics.toolTip = [summary componentsJoinedByString:@"\n"];
    self.status.toolTip = self.status.stringValue;
    self.item.button.accessibilityLabel = [NSString stringWithFormat:@"%@, %@", self.name.stringValue,
        self.metrics.accessibilityLabel];
    NSString *title = hasRates ? [NSString stringWithFormat:@"%@\n%@", reading[@"rates"][1], reading[@"rates"][0]] : @"";
    NSMutableParagraphStyle *style = [[NSMutableParagraphStyle alloc] init];
    style.alignment = NSTextAlignmentRight;
    style.minimumLineHeight = style.maximumLineHeight = 10;
    self.item.button.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
        NSFontAttributeName:[NSFont monospacedDigitSystemFontOfSize:9 weight:NSFontWeightMedium],
        NSParagraphStyleAttributeName:style, NSBaselineOffsetAttributeName:@(-5)
    }];
    [self setPace:number(state[@"interval"]) / 1000];
}
@end

void tx_tray_update(NSStatusItem *item, const void *bytes, size_t size, TXAction action) {
    NSData *data = [NSData dataWithBytes:bytes length:size];
    NSDictionary *state = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
    if (!state) return;
    TXPin *pin = objc_getAssociatedObject(item, &presentationKey);
    if (!pin) {
        pin = [[TXPin alloc] init];
        pin.item = item;
        pin.action = action;
        objc_setAssociatedObject(item, &presentationKey, pin, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    }
    [pin update:state];
}

void tx_tray_popover(NSStatusItem *item, bool toggle) {
    TXPin *pin = objc_getAssociatedObject(item, &presentationKey);
    if (pin.popover.shown) [pin.popover performClose:nil];
    else if (toggle && !(NSEvent.modifierFlags & NSEventModifierFlagControl)) {
        [pin.popover showRelativeToRect:item.button.bounds ofView:item.button preferredEdge:NSRectEdgeMaxY];
    }
}

// Use the system's own symbol catalog, including names saved by older clients.
size_t tx_snippet_symbol(const char *name, uint8_t *out, size_t limit) {
    @autoreleasepool {
        NSImage *icon = [NSImage imageWithSystemSymbolName:[NSString stringWithUTF8String:name]
                                accessibilityDescription:nil];
        if (!icon) return 0;
        NSImageSymbolConfiguration *style = [NSImageSymbolConfiguration configurationWithPointSize:32
                                                                                              weight:NSFontWeightRegular];
        icon = [icon imageWithSymbolConfiguration:style];
        NSData *tiff = icon.TIFFRepresentation;
        if (!tiff) return 0;
        NSBitmapImageRep *bitmap = [NSBitmapImageRep imageRepWithData:tiff];
        NSData *png = [bitmap representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        if (!png.length || png.length > limit) return 0;
        memcpy(out, png.bytes, png.length);
        return png.length;
    }
}

@interface TXSnippetChoice : NSObject
@property NSInteger index;
@end
@implementation TXSnippetChoice
- (void)selectAction:(NSMenuItem *)item { self.index = item.tag; }
@end

int32_t tx_snippet_menu(const uint8_t *bytes, size_t size) {
    @autoreleasepool {
        NSData *data = [NSData dataWithBytes:bytes length:size];
        NSArray *entries = [NSJSONSerialization JSONObjectWithData:data options:0 error:nil];
        NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
        menu.autoenablesItems = NO;
        TXSnippetChoice *choice = [[TXSnippetChoice alloc] init];
        choice.index = -1;
        for (NSUInteger i = 0; i < entries.count; ++i) {
            NSArray *entry = entries[i];
            if (i == 2 && entries.count < 5) [menu addItem:NSMenuItem.separatorItem];
            NSMenuItem *item = [menu addItemWithTitle:entry[0] action:@selector(selectAction:) keyEquivalent:@""];
            item.target = choice;
            item.tag = i;
            item.enabled = [entry[1] boolValue];
        }
        [menu popUpMenuPositioningItem:nil atLocation:NSEvent.mouseLocation inView:nil];
        return (int32_t)choice.index;
    }
}
