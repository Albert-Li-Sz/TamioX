// Link with src-tauri/src/terminal_paste.m using -fobjc-arc -fblocks -framework AppKit.
// All windows stay invisible. No terminal, vault or system clipboard is involved.
#import <AppKit/AppKit.h>

extern BOOL tx_attach_paste_preview(NSAlert *, NSDictionary *);
extern void tx_cancel_terminal_paste(void *, const char *);

int main(void) {
    @autoreleasepool {
        [NSApplication.sharedApplication setActivationPolicy:NSApplicationActivationPolicyProhibited];
        NSWindow *parent = [[NSWindow alloc] initWithContentRect:NSMakeRect(-5000, -5000, 800, 600)
                                                      styleMask:NSWindowStyleMaskTitled
                                                        backing:NSBackingStoreBuffered defer:NO];
        parent.alphaValue = 0;
        NSAlert *alert = [[NSAlert alloc] init];
        alert.messageText = @"Test";
        NSButton *paste = [alert addButtonWithTitle:@"Paste"];
        NSButton *cancel = [alert addButtonWithTitle:@"Cancel"];
        cancel.keyEquivalent = @"\e";
        NSString *request = NSUUID.UUID.UUIDString;
        NSString *preview = [@"" stringByPaddingToLength:4096 withString:@"line\n" startingAtIndex:0];
        NSDictionary *args = @{@"id": request, @"preview": preview};
        assert(!tx_attach_paste_preview(alert, @{}));
        tx_cancel_terminal_paste((__bridge void *)parent, request.UTF8String);
        assert(!tx_attach_paste_preview(alert, args));

        NSString *current = NSUUID.UUID.UUIDString;
        assert(tx_attach_paste_preview(alert, @{@"id": current, @"preview": preview}));
        NSScrollView *scroll = (NSScrollView *)alert.accessoryView;
        NSTextView *text = scroll.documentView;
        assert(NSEqualSizes(scroll.frame.size, NSMakeSize(440, 110)));
        assert(scroll.hasVerticalScroller && [text.string isEqualToString:preview]);
        assert(!text.isEditable && text.isSelectable && !text.isRichText);
        assert(text.font.pointSize == 11 && text.font.isFixedPitch);

        alert.window.alphaValue = 0;
        __block NSModalResponse result = 0;
        [alert beginSheetModalForWindow:parent completionHandler:^(NSModalResponse response) {
            result = response;
        }];
        assert(!paste.keyEquivalent.length && alert.window.defaultButtonCell != paste.cell);
        assert([cancel.keyEquivalent isEqualToString:@"\e"]);
        tx_cancel_terminal_paste((__bridge void *)parent, request.UTF8String);
        assert(result == 0 && parent.attachedSheet == alert.window);
        tx_cancel_terminal_paste((__bridge void *)parent, current.UTF8String);
        NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:3];
        while (!result && deadline.timeIntervalSinceNow > 0) {
            [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.02]];
        }
        assert(result == NSAlertSecondButtonReturn);
        puts("AppKit terminal paste preview and cancellation passed");
    }
    return 0;
}
