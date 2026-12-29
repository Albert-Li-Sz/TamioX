#import <AppKit/AppKit.h>

// The cancellation IPC can reach the main thread before the original async
// request. Remember only recent request IDs, never the clipboard contents.
static NSMutableOrderedSet<NSString *> *cancelledPastes;

static NSString *pasteIdentifier(NSString *identifier) {
    return [@"tamiox.paste." stringByAppendingString:identifier];
}

void tx_cancel_terminal_paste(void *native, const char *request) {
    NSWindow *window = (__bridge NSWindow *)native;
    NSString *identifier = pasteIdentifier([NSString stringWithUTF8String:request]);
    NSWindow *sheet = window.attachedSheet;
    if ([sheet.identifier isEqualToString:identifier]) {
        [window endSheet:sheet returnCode:NSAlertSecondButtonReturn];
    } else {
        if (!cancelledPastes) cancelledPastes = [NSMutableOrderedSet orderedSet];
        [cancelledPastes addObject:identifier];
        if (cancelledPastes.count > 32) [cancelledPastes removeObjectAtIndex:0];
    }
}

BOOL tx_attach_paste_preview(NSAlert *alert, NSDictionary *paste) {
    NSString *request = paste[@"id"];
    NSString *preview = paste[@"preview"];
    // Each escaped UTF-16 unit takes at most six characters, plus an ellipsis.
    if (![request isKindOfClass:NSString.class] || request.length != 36 ||
        ![[NSUUID alloc] initWithUUIDString:request] ||
        ![preview isKindOfClass:NSString.class] || !preview.length || preview.length > 4096 * 6 + 1)
        return NO;
    NSString *identifier = pasteIdentifier(request);
    if ([cancelledPastes containsObject:identifier]) {
        [cancelledPastes removeObject:identifier];
        return NO;
    }

    NSScrollView *scroll = [[NSScrollView alloc] initWithFrame:NSMakeRect(0, 0, 440, 110)];
    scroll.borderType = NSBezelBorder;
    scroll.hasVerticalScroller = YES;
    NSSize size = scroll.contentSize;
    NSTextView *text = [[NSTextView alloc] initWithFrame:NSMakeRect(0, 0, size.width, size.height)];
    text.richText = NO;
    text.editable = NO;
    text.selectable = YES;
    text.autoresizingMask = NSViewWidthSizable;
    text.verticallyResizable = YES;
    text.maxSize = NSMakeSize(CGFLOAT_MAX, CGFLOAT_MAX);
    text.textContainer.widthTracksTextView = YES;
    text.textContainerInset = NSMakeSize(4, 6);
    text.font = [NSFont monospacedSystemFontOfSize:11 weight:NSFontWeightRegular];
    text.string = preview;
    scroll.documentView = text;
    alert.accessoryView = scroll;
    alert.window.identifier = identifier;
    // Return may already be queued by the terminal user as the sheet opens.
    // Require a deliberate action before pasting a command.
    alert.buttons.firstObject.keyEquivalent = @"";
    alert.window.defaultButtonCell = nil;
    alert.window.initialFirstResponder = alert.buttons.lastObject;
    return YES;
}
