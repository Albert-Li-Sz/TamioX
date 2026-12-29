// NSOpenPanel can select files and directories in a single transaction.
// The cross-platform picker exposes only one of those modes at a time.
#import <AppKit/AppKit.h>
#include <string.h>

char *tx_choose_files(const char *title) {
    @autoreleasepool {
        NSOpenPanel *panel = [NSOpenPanel openPanel];
        panel.canChooseFiles = YES;
        panel.canChooseDirectories = YES;
        panel.allowsMultipleSelection = YES;
        panel.resolvesAliases = NO;
        panel.message = [NSString stringWithUTF8String:title];
        NSMutableArray<NSString *> *paths = [NSMutableArray array];
        if ([panel runModal] == NSModalResponseOK) {
            for (NSURL *url in panel.URLs) {
                if (!url.isFileURL || !url.path) return NULL;
                [paths addObject:url.path];
            }
        }
        NSData *data = [NSJSONSerialization dataWithJSONObject:paths options:0 error:nil];
        if (!data) return NULL;
        return strndup(data.bytes, data.length);
    }
}
