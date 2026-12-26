// Doom without a screen: shows its own demos and prints a checksum of what one would see.
// With -shot N, frame N also goes to stderr as a picture.
#include "doomgeneric.h"
#include <stdio.h>
#include <string.h>

enum { FRAMES = 2000 };

static uint32_t now, hash = 2166136261u;
static int frame, shot;

void DG_Init(void) {}

// Time only passes when someone asks for it, so every run is the same.
uint32_t DG_GetTicksMs(void) {
    return ++now;
}

void DG_SleepMs(uint32_t ms) {
    now += ms;
}

int DG_GetKey(int *pressed, unsigned char *key) {
    return 0;
}

void DG_SetWindowTitle(const char *title) {
    printf("%s\n", title);
}

void DG_DrawFrame(void) {
    const int pixels = DOOMGENERIC_RESX * DOOMGENERIC_RESY;
    for (int i = 0; i < pixels; i++)
        hash = (hash ^ DG_ScreenBuffer[i]) * 16777619u;
    if (++frame % 100 == 0)
        printf("%d %08x\n", frame, hash);
    if (frame == shot) {
        fprintf(stderr, "P6 %d %d 255\n", DOOMGENERIC_RESX, DOOMGENERIC_RESY);
        for (int i = 0; i < pixels; i++) {
            uint32_t p = DG_ScreenBuffer[i];
            putc(p >> 16, stderr), putc(p >> 8, stderr), putc(p, stderr);
        }
    }
}

int main(int argc, char **argv) {
    if (argc > 2 && strcmp(argv[argc - 2], "-shot") == 0)
        sscanf(argv[argc - 1], "%d", &shot);
    doomgeneric_Create(argc, argv);
    while (frame < FRAMES)
        doomgeneric_Tick();
    return 0;
}
