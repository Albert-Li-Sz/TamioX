// AppKit presentation for the status items owned by Tauri. The view has no
// access to the vault or to SSH. All actions go through the Rust menu handler.
#import <AppKit/AppKit.h>
#import <objc/runtime.h>
#include <stdbool.h>

typedef void (*TXAction)(const char *);
static NSImage *frames[6];
static char presentationKey;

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

static void arc(NSPoint center, double start, double end, NSColor *color) {
    NSBezierPath *path = [NSBezierPath bezierPath];
    path.lineWidth = 4;
    [path appendBezierPathWithArcWithCenter:center radius:20 startAngle:start endAngle:end clockwise:NO];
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
@property (strong) NSMutableArray<NSArray *> *history;
@end

@implementation TXMetricView
- (BOOL)isFlipped { return YES; }

- (void)drawRect:(NSRect)dirty {
    NSDictionary *reading = self.state[@"reading"], *labels = self.state[@"labels"];
    NSFont *font = [NSFont systemFontOfSize:12];
    NSColor *secondary = NSColor.secondaryLabelColor;
    if ([reading[@"status"] length]) {
        caption(reading[@"status"], NSMakeRect(10, 91, 328, 30), font, secondary);
        return;
    }
    NSBezierPath *card = [NSBezierPath bezierPathWithRoundedRect:NSInsetRect(self.bounds, .5, .5) xRadius:12 yRadius:12];
    [NSColor.controlBackgroundColor setFill];
    [card fill];
    [NSColor.separatorColor setStroke];
    card.lineWidth = .5;
    [card stroke];
    for (NSUInteger i = 0; i < 3; i++) {
        NSNumber *value = reading[@"gauges"][i];
        double percent = fmax(0, fmin(100, number(value)));
        NSPoint center = NSMakePoint(63 + 111 * i, 37);
        arc(center, -90, 270, NSColor.quaternaryLabelColor);
        if (i == 1 && number(reading[@"cache"]) > 0) {
            double cached = fmin(100, percent + number(reading[@"cache"]));
            arc(center, -90, -90 + 3.6 * cached, NSColor.tertiaryLabelColor);
        }
        if (percent > 0) {
            NSColor *color = percent >= 90 ? NSColor.systemRedColor :
                percent >= 75 ? NSColor.systemOrangeColor : NSColor.systemGreenColor;
            arc(center, -90, -90 + 3.6 * percent, color);
        }
        NSString *text = value == (id)NSNull.null ? @"—" : [NSString stringWithFormat:@"%.0f%%", percent];
        caption(text, NSMakeRect(center.x - 30, 30, 60, 16), [NSFont boldSystemFontOfSize:10], NSColor.labelColor);
        caption(labels[@"gauges"][i], NSMakeRect(center.x - 45, 64, 90, 18), font, secondary);
    }
    caption(reading[@"detail"], NSMakeRect(8, 87, 332, 32), font, secondary);
    for (NSUInteger i = 0; i < 2; i++) {
        CGFloat left = 16 + i * 166;
        NSColor *color = i == 0 ? NSColor.systemGreenColor : NSColor.controlAccentColor;
        caption(reading[@"rates"][i], NSMakeRect(left, 119, 150, 20),
                [NSFont monospacedDigitSystemFontOfSize:12 weight:NSFontWeightMedium], NSColor.labelColor);
        double peak = 1;
        for (NSArray *point in self.history) peak = fmax(peak, number(point[i]));
        NSBezierPath *path = [NSBezierPath bezierPath];
        path.lineWidth = 1.7;
        path.lineJoinStyle = NSLineJoinStyleRound;
        for (NSUInteger j = 0; j < self.history.count; j++) {
            NSPoint point = NSMakePoint(left + j * 150.0 / MAX(1, self.history.count - 1),
                                        184 - 40 * number(self.history[j][i]) / peak);
            if (j == 0) [path moveToPoint:point];
            else [path lineToPoint:point];
        }
        [color setStroke];
        [path stroke];
    }
}
@end

@interface TXPin : NSObject
@property (weak) NSStatusItem *item;
@property TXAction action;
@property (strong) TXMetricView *metrics;
@property (strong) NSPopover *popover;
@property (strong) NSTextField *name, *address;
@property (strong) NSButton *remove, *terminal, *monitor, *open;
@property (strong) NSTimer *timer;
@property NSUInteger frame;
@end

@implementation TXPin
- (void)dealloc {
    [_timer invalidate];
    [_popover close];
}

- (void)click:(NSButton *)sender {
    [self.popover performClose:nil];
    NSString *server = self.metrics.state[@"server"][@"id"];
    NSString *action = sender == self.terminal ? @"host:" : sender == self.monitor ? @"monitor:" :
        sender == self.remove ? @"unpin:" : nil;
    self.action((action ? [action stringByAppendingString:server] : @"open").UTF8String);
}

- (NSButton *)button:(NSRect)frame symbol:(NSString *)symbol {
    NSButton *button = [NSButton buttonWithTitle:@"" target:self action:@selector(click:)];
    button.frame = frame;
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
    NSView *view = [[NSView alloc] initWithFrame:NSMakeRect(0, 0, 380, 334)];
    controller.view = view;
    _name = [NSTextField labelWithString:@""];
    _name.frame = NSMakeRect(16, 300, 310, 20);
    _name.font = [NSFont boldSystemFontOfSize:14];
    _address = [NSTextField labelWithString:@""];
    _address.frame = NSMakeRect(16, 281, 310, 18);
    _address.textColor = NSColor.secondaryLabelColor;
    _address.font = [NSFont monospacedSystemFontOfSize:12 weight:NSFontWeightRegular];
    _name.lineBreakMode = _address.lineBreakMode = NSLineBreakByTruncatingMiddle;
    _remove = [self button:NSMakeRect(329, 286, 35, 28) symbol:@"xmark"];
    _remove.bordered = NO;
    _remove.imagePosition = NSImageOnly;
    _metrics = [[TXMetricView alloc] initWithFrame:NSMakeRect(16, 64, 348, 200)];
    _metrics.history = [NSMutableArray array];
    _terminal = [self button:NSMakeRect(12, 16, 105, 28) symbol:@"terminal"];
    _monitor = [self button:NSMakeRect(119, 16, 105, 28) symbol:@"waveform.path.ecg"];
    _open = [self button:NSMakeRect(232, 16, 136, 28) symbol:nil];
    _open.keyEquivalent = @"\r";
    for (NSView *child in @[_name, _address, _remove, _metrics, _terminal, _monitor, _open]) [view addSubview:child];
    for (NSNumber *y in @[@50, @276]) {
        NSBox *divider = [[NSBox alloc] initWithFrame:NSMakeRect(0, y.doubleValue, 380, 1)];
        divider.boxType = NSBoxSeparator;
        [view addSubview:divider];
    }
    _popover = [[NSPopover alloc] init];
    _popover.behavior = NSPopoverBehaviorTransient;
    _popover.contentViewController = controller;
    _popover.contentSize = view.frame.size;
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
    self.name.frame = NSMakeRect(16, self.address.stringValue.length ? 300 : 291, 310, 20);
    self.remove.toolTip = labels[@"unpin"];
    self.remove.accessibilityLabel = labels[@"unpin"];
    self.terminal.title = labels[@"terminal"];
    self.monitor.title = labels[@"monitor"];
    self.open.title = labels[@"open"];
    self.popover.appearance = [state[@"theme"] isEqual:@"dark"] ? [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua]
        : [state[@"theme"] isEqual:@"light"] ? [NSAppearance appearanceNamed:NSAppearanceNameAqua] : NSApp.effectiveAppearance;
    NSArray *traffic = reading[@"traffic"];
    BOOL hasRates = [traffic[0] isKindOfClass:NSNumber.class] || [traffic[1] isKindOfClass:NSNumber.class];
    if (!hasRates) {
        [self.metrics.history removeAllObjects];
    } else if (![reading[@"time"] isEqual:self.metrics.state[@"reading"][@"time"]]) {
        [self.metrics.history addObject:traffic];
        if (self.metrics.history.count > 60) [self.metrics.history removeObjectAtIndex:0];
    }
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
