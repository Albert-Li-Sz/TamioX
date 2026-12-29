// Build a disposable, offscreen AppKit harness with tests/nativeTray.sh.
#import "../src-tauri/src/tray/macos.m"
#include <assert.h>

static NSString *lastAction;
static void navigate(const char *action) { lastAction = [NSString stringWithUTF8String:action]; }

static void answer(void *context, bool accepted) {
    assert(!accepted);
    *(bool *)context = true;
}

static void checkHiddenWindow(NSWindow *window) {
    NSDictionary *payload = @{@"title":@"Paste?", @"body":@"Test", @"label":@"Paste", @"cancel":@"Cancel",
        @"paste":@{@"id":NSUUID.UUID.UUIDString, @"preview":@"test"}};
    NSData *data = [NSJSONSerialization dataWithJSONObject:payload options:0 error:nil];
    bool completed = false;
    tx_native_alert(window, data.bytes, data.length, &completed, answer);
    assert(completed && !window.visible && !window.attachedSheet);
    tx_desktop_focus(window);
    [NSRunLoop.mainRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.01]];
    assert(!window.visible);
}

static void checkSidebar(NSWindow *window) {
    NSUserDefaults *prefs = NSUserDefaults.standardUserDefaults;
    for (int mode = 1; mode <= 3; mode++) {
        [prefs setVolatileDomain:@{@"NSTableViewDefaultSizeMode": @(mode)} forName:NSArgumentDomain];
        assert(tx_sidebar_update(window, "Toggle Sidebar", false, navigate) == mode);
    }
    [window.contentView layoutSubtreeIfNeeded];
    TXSidebarButton *button = window.contentView.subviews.lastObject;
    assert([button isKindOfClass:TXSidebarButton.class]);
    assert(NSContainsRect(window.contentView.bounds, button.frame));
    NSRect alignment = [button alignmentRectForFrame:button.frame];
    assert(NSWidth(alignment) == 28 && NSMinX(alignment) >= 88);
    assert(fabs(NSMaxY(window.contentView.bounds) - NSMidY(alignment) - 26) < 1);
    [button toggleSidebar:nil];
    assert([lastAction isEqual:@"toggle-sidebar"]);
    lastAction = nil;
    tx_sidebar_update(window, "Toggle Sidebar", true, navigate);
    assert(button.hidden);
    [button toggleSidebar:nil];
    assert(!lastAction);
    assert(!window.visible);
}

static void checkPopover(void) {
    TXPin *pin = [[TXPin alloc] init];
    pin.action = navigate;
    NSView *view = pin.popover.contentViewController.view;
    assert(NSEqualSizes(pin.popover.contentSize, NSMakeSize(380, 480)));
    assert([(NSVisualEffectView *)view state] == NSVisualEffectStateInactive);
    assert(pin.popover.delegate == pin);
    NSString *longName = [@"server" stringByPaddingToLength:200 withString:@"-test" startingAtIndex:0];
    NSDictionary *server = @{@"id":@"abc", @"name":longName, @"address":@"[2001:db8::1]:2222"};
    NSDictionary *labels = @{@"gauges":@[@"CPU", @"MEM", @"DISK"], @"unpin":@"Unpin",
        @"terminal":@"Terminal", @"monitor":@"Monitor", @"open":@"Open TamioX"};
    NSMutableDictionary *reading = [@{@"status":@"", @"detail":@"Load 0.20", @"loadSummary":@"Load 0.20",
        @"uptime":@0, @"gauges":@[@21, @85, @90], @"traffic":@[@12, @46],
        @"rates":@[@"↓ 12 B/s", @"↑ 46 B/s"]} mutableCopy];
    NSDictionary *state = @{@"server":server, @"labels":labels, @"reading":reading,
        @"theme":@"dark", @"curves":@[@[@0, @1], @[@1, @0]]};
    [pin update:state];
    [view layoutSubtreeIfNeeded];
    assert([pin.name.toolTip isEqual:longName]);
    NSRect label = [pin.name alignmentRectForFrame:pin.name.frame];
    assert(!pin.name.hidden && NSContainsRect(pin.name.superview.bounds, label));
    assert(NSWidth(label) <= 316);
    assert(NSWidth(pin.metrics.frame) == 348 && !pin.metrics.hidden && pin.status.hidden);
    assert([pin.metrics.accessibilityLabel containsString:@"CPU 21%"]);
    assert([loadSummary(reading) hasSuffix:@"up —"]);
    assert([pin.popover.appearance.name isEqual:NSAppearanceNameDarkAqua]);
    NSBitmapImageRep *bitmap = [pin.metrics bitmapImageRepForCachingDisplayInRect:pin.metrics.bounds];
    [pin.metrics cacheDisplayInRect:pin.metrics.bounds toBitmapImageRep:bitmap];
    assert(bitmap.pixelsWide >= 348);
    reading[@"status"] = @"Offline · Session closed";
    [pin update:state];
    assert(!pin.status.hidden && pin.metrics.hidden);
    assert([pin.status.toolTip isEqual:reading[@"status"]]);
    [pin click:pin.remove];
    assert([lastAction isEqual:@"unpin:abc"]);
    [pin click:pin.terminal];
    assert([lastAction isEqual:@"host:abc"]);
    [pin click:pin.monitor];
    assert([lastAction isEqual:@"monitor:abc"]);
}

int main(void) {
    @autoreleasepool {
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyProhibited];
        assert([NSBundle.mainBundle.bundleIdentifier hasPrefix:@"test.tamiox.offscreen."]);
        char *build = tx_build_number();
        assert(build && !strcmp(build, "901"));
        free(build);
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 960, 640)
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskFullSizeContentView |
                NSWindowStyleMaskClosable | NSWindowStyleMaskResizable | NSWindowStyleMaskMiniaturizable
            backing:NSBackingStoreBuffered defer:NO];
        tx_desktop_appearance(window, 1, false);
        assert([NSApp.appearance.name isEqual:NSAppearanceNameAqua]);
        tx_desktop_appearance(window, 2, true);
        assert([NSApp.appearance.name isEqual:NSAppearanceNameDarkAqua]);
        checkSidebar(window);
        checkHiddenWindow(window);
        checkPopover();
        tx_desktop_appearance(window, 0, false);
        assert(!NSApp.appearance);
        uint8_t icon[32 * 32 * 4] = {0};
        assert(!tx_tray_terminal_icon(icon, sizeof(icon) - 1));
        assert(tx_tray_terminal_icon(icon, sizeof(icon)));
        NSUInteger opaque = 0;
        for (NSUInteger i = 3; i < sizeof(icon); i += 4) opaque += icon[i] > 0;
        assert(opaque > 50 && opaque < 900);
        assert(!window.visible);
        puts("Offscreen native tray checks passed");
    }
}
