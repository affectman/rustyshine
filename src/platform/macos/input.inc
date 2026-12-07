typedef struct {
    bool keys[256], buttons[5];
    bool capsLock;
    int scrollX, scrollY;
    CGRect imageInStream;
    CGPoint lastClickPoint[5];
    NSTimeInterval lastClickTime[5];
    unsigned clickCount[5];
    // Where this stream last put the pointer. CGEventPost is asynchronous, so asking
    // WindowServer right after a move can return the position before it, and fast
    // relative motion would lose steps.
    CGPoint pointer;
    NSTimeInterval pointerAt;
} RSInput;

// Moonlight sends Windows virtual-key codes. Quartz expects physical macOS key codes.
static int macKey(int vk) {
    static const int letters[] = {0,11,8,2,14,3,5,4,34,38,40,37,46,45,31,35,12,15,1,17,32,9,13,7,16,6};
    static const int digits[] = {29,18,19,20,21,23,22,26,28,25};
    static const int keypad[] = {82,83,84,85,86,87,88,89,91,92};
    static const int functions[] = {122,120,99,118,96,97,98,100,101,109,103,111,105,107,113,106,64,79,80,90};
    if (vk >= 'A' && vk <= 'Z') return letters[vk-'A'];
    if (vk >= '0' && vk <= '9') return digits[vk-'0'];
    if (vk >= 0x60 && vk <= 0x69) return keypad[vk-0x60];
    if (vk >= 0x70 && vk <= 0x83) return functions[vk-0x70];
    switch (vk) {
        case 0x08: return 51; case 0x09: return 48; case 0x0c: return 71;
        case 0x0d: return 36; case 0x10: case 0xa0: return 56;
        case 0x11: case 0xa2: return 59; case 0x12: case 0xa4: return 58;
        case 0xa1: return 60; case 0xa3: return 62; case 0xa5: return 61;
        case 0x14: return 57; case 0x1b: return 53; case 0x20: return 49;
        case 0x21: return 116; case 0x22: return 121; case 0x23: return 119;
        case 0x24: return 115; case 0x25: return 123; case 0x26: return 126;
        case 0x27: return 124; case 0x28: return 125;
        case 0x2d: return 114; case 0x2e: return 117;
        case 0x5b: return 55; case 0x5c: return 54;
        case 0x6a: return 67; case 0x6b: return 69; case 0x6d: return 78;
        case 0x6e: return 65; case 0x6f: return 75; case 0x90: return 71;
        case 0xba: return 41; case 0xbb: return 24; case 0xbc: return 43;
        case 0xbd: return 27; case 0xbe: return 47; case 0xbf: return 44;
        case 0xc0: return 50; case 0xdb: return 33; case 0xdc: return 42;
        case 0xdd: return 30; case 0xde: return 39; case 0xe2: return 10;
        default: return -1;
    }
}
static CGEventFlags modifiers(const RSInput *i) {
    CGEventFlags f = 0;
    if (i->keys[0x10] || i->keys[0xa0] || i->keys[0xa1]) f |= kCGEventFlagMaskShift;
    if (i->keys[0x11] || i->keys[0xa2] || i->keys[0xa3]) f |= kCGEventFlagMaskControl;
    if (i->keys[0x12] || i->keys[0xa4] || i->keys[0xa5]) f |= kCGEventFlagMaskAlternate;
    if (i->keys[0x5b] || i->keys[0x5c]) f |= kCGEventFlagMaskCommand;
    if (i->capsLock) f |= kCGEventFlagMaskAlphaShift;
    return f;
}
static void postEvent(CGEventRef event, RSInput *state) {
    if (!event) return;
    CGEventSetFlags(event,modifiers(state));
    CGEventPost(kCGHIDEventTap,event);
    CFRelease(event);
}
static CGPoint mousePosition(void) {
    CGEventRef current = CGEventCreate(NULL);
    if (!current) return CGPointZero;
    CGPoint point = CGEventGetLocation(current);
    CFRelease(current);
    return point;
}
// The pointer this stream moved within the last quarter second, else the system's.
static CGPoint currentPointer(const RSInput *state) {
    if (state->pointerAt > 0 && NSProcessInfo.processInfo.systemUptime - state->pointerAt < 0.25)
        return state->pointer;
    return mousePosition();
}
static void keyEvent(RSInput *state, int vk, bool down) {
    int key = macKey(vk);
    if (key < 0 || vk < 0 || vk >= 256) return;
    const bool repeat = down && state->keys[vk];
    state->keys[vk] = down;
    if (vk == 0x14 && down && !repeat) state->capsLock = !state->capsLock;
    CGEventRef event = CGEventCreateKeyboardEvent(NULL,(CGKeyCode)key,down);
    if (event && repeat) CGEventSetIntegerValueField(event,kCGKeyboardEventAutorepeat,1);
    postEvent(event,state);
}
static void mouseButton(RSInput *state, int index, bool down) {
    if (index < 0 || index >= 5) return;
    const CGEventType events[][2] = {
        {kCGEventLeftMouseUp,kCGEventLeftMouseDown}, {kCGEventRightMouseUp,kCGEventRightMouseDown},
        {kCGEventOtherMouseUp,kCGEventOtherMouseDown}
    };
    state->buttons[index] = down;
    CGPoint point = currentPointer(state);
    if (down) {
        NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
        CGPoint previous = state->lastClickPoint[index];
        bool repeated = now-state->lastClickTime[index] <= NSEvent.doubleClickInterval &&
            hypot(point.x-previous.x,point.y-previous.y) <= 4;
        state->clickCount[index] = repeated ? MIN(state->clickCount[index]+1,3u) : 1;
        state->lastClickTime[index] = now;
        state->lastClickPoint[index] = point;
    }
    CGEventRef event = CGEventCreateMouseEvent(NULL,events[MIN(index,2)][down],point,(CGMouseButton)index);
    if (event) CGEventSetIntegerValueField(event,kCGMouseEventClickState,state->clickCount[index]);
    postEvent(event,state);
}
static void rsReleaseInput(RSInput *state) {
    for (int vk = 0; vk < 256; ++vk) if (state->keys[vk]) keyEvent(state,vk,false);
    for (int i = 0; i < 5; ++i) if (state->buttons[i]) mouseButton(state,i,false);
}
static void rsSendInput(RSInput *state, CGDirectDisplayID display, int kind, int a, int b, int c, int d) {
    switch (kind) {
        case 1: case 2: keyEvent(state,a,kind==1); break;
        case 5: case 6: mouseButton(state,a-0x110,kind==5); break;
        case 3: case 4: {
            if (kind==4 && (c<2 || d<2)) return;
            CGRect bounds = CGDisplayBounds(display);
            CGPoint old = currentPointer(state), point = old;
            if (kind==3) { point.x += a; point.y += b; }
            else {
                CGRect image = state->imageInStream;
                double x = ((double)a/(c-1)-image.origin.x)/image.size.width;
                double y = ((double)b/(d-1)-image.origin.y)/image.size.height;
                point.x = bounds.origin.x + (bounds.size.width-1)*fmin(1,fmax(0,x));
                point.y = bounds.origin.y + (bounds.size.height-1)*fmin(1,fmax(0,y));
            }
            point.x = fmax(CGRectGetMinX(bounds),fmin(CGRectGetMaxX(bounds)-1,point.x));
            point.y = fmax(CGRectGetMinY(bounds),fmin(CGRectGetMaxY(bounds)-1,point.y));
            CGEventType type = kCGEventMouseMoved;
            int button = 0;
            for (int i = 0; i < 5; ++i) if (state->buttons[i]) {
                button = i;
                type = i==0 ? kCGEventLeftMouseDragged : i==1 ? kCGEventRightMouseDragged : kCGEventOtherMouseDragged;
                break;
            }
            CGEventRef event = CGEventCreateMouseEvent(NULL,type,point,(CGMouseButton)button);
            if (event) {
                CGEventSetIntegerValueField(event,kCGMouseEventDeltaX,kind==3 ? a : llround(point.x-old.x));
                CGEventSetIntegerValueField(event,kCGMouseEventDeltaY,kind==3 ? b : llround(point.y-old.y));
            }
            postEvent(event,state);
            state->pointer = point;
            state->pointerAt = NSProcessInfo.processInfo.systemUptime;
            break;
        }
        case 7: case 8: {
            int *sum = kind==7 ? &state->scrollY : &state->scrollX;
            *sum += a;
            int pixels = *sum/6;
            *sum %= 6;
            if (pixels) postEvent(CGEventCreateScrollWheelEvent(NULL,kCGScrollEventUnitPixel,2,
                kind==7 ? pixels : 0,kind==8 ? -pixels : 0),state);
            break;
        }
    }
}
