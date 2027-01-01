/*
 * Loads the built PS3300Call.driver in this process, the way the audio server would through its
 * factory, and checks what a call app sees: the device's name, rates and streams, the loopback
 * from output to input, silence where nothing was written, and a rate change through the host.
 * It runs without installing anything. Usage: selftest <path to PS3300Call.driver>
 */

#include <CoreAudio/AudioServerPlugIn.h>
#include <dlfcn.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

typedef void *(*Factory)(CFAllocatorRef, CFUUIDRef);

static int failures = 0;
#define CHECK(cond, what)                                   \
    do {                                                    \
        if (!(cond)) {                                      \
            fprintf(stderr, "FAIL %s (line %d)\n", what, __LINE__); \
            failures++;                                     \
        }                                                   \
    } while (0)

static AudioServerPlugInDriverRef gDriver;
static UInt64 gRequested = UINT64_MAX;

static OSStatus PropertiesChanged(AudioServerPlugInHostRef h, AudioObjectID o, UInt32 n,
                                  const AudioObjectPropertyAddress *a) {
    (void)h; (void)o; (void)n; (void)a;
    return 0;
}
static OSStatus CopyFromStorage(AudioServerPlugInHostRef h, CFStringRef k, CFPropertyListRef *d) {
    (void)h; (void)k;
    *d = NULL;
    return 0;
}
static OSStatus WriteToStorage(AudioServerPlugInHostRef h, CFStringRef k, CFPropertyListRef d) {
    (void)h; (void)k; (void)d;
    return 0;
}
static OSStatus DeleteFromStorage(AudioServerPlugInHostRef h, CFStringRef k) {
    (void)h; (void)k;
    return 0;
}
static OSStatus RequestChange(AudioServerPlugInHostRef h, AudioObjectID device, UInt64 action, void *info) {
    (void)h;
    gRequested = action;
    return (*gDriver)->PerformDeviceConfigurationChange(gDriver, device, action, info);
}

static AudioServerPlugInHostInterface gHost = {
    PropertiesChanged, CopyFromStorage, WriteToStorage, DeleteFromStorage, RequestChange,
};

static OSStatus Get(AudioObjectID object, AudioObjectPropertySelector selector, AudioObjectPropertyScope scope,
                    UInt32 size, void *out, UInt32 *got) {
    AudioObjectPropertyAddress a = { selector, scope, kAudioObjectPropertyElementMain };
    return (*gDriver)->GetPropertyData(gDriver, object, 0, &a, 0, NULL, size, got, out);
}

static void Cycle(UInt32 op, AudioObjectID stream, Float64 sampleTime, Float32 *buffer, UInt32 frames) {
    AudioServerPlugInIOCycleInfo info;
    memset(&info, 0, sizeof info);
    info.mInputTime.mSampleTime = sampleTime;
    info.mOutputTime.mSampleTime = sampleTime;
    (*gDriver)->DoIOOperation(gDriver, 2, stream, 0, op, frames, &info, buffer, NULL);
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: selftest <PS3300Call.driver>\n");
        return 2;
    }
    char path[4096];
    snprintf(path, sizeof path, "%s/Contents/MacOS/PS3300Call", argv[1]);
    void *lib = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (lib == NULL) {
        fprintf(stderr, "FAIL dlopen: %s\n", dlerror());
        return 1;
    }
    Factory create = (Factory)dlsym(lib, "PS3300Call_Create");
    CHECK(create != NULL, "factory symbol");
    if (create == NULL) {
        return 1;
    }
    CHECK(create(NULL, IUnknownUUID) == NULL, "factory refuses another type");
    gDriver = (AudioServerPlugInDriverRef)create(NULL, kAudioServerPlugInTypeUUID);
    CHECK(gDriver != NULL, "factory makes the driver");
    if (gDriver == NULL) {
        return 1;
    }
    void *again = NULL;
    CHECK((*gDriver)->QueryInterface(gDriver, CFUUIDGetUUIDBytes(kAudioServerPlugInDriverInterfaceUUID), &again) == 0 &&
              again == gDriver,
          "driver interface");
    CHECK((*gDriver)->Initialize(gDriver, &gHost) == 0, "initialize");

    UInt32 got = 0;
    AudioObjectID devices[4] = { 0 };
    CHECK(Get(1, kAudioPlugInPropertyDeviceList, kAudioObjectPropertyScopeGlobal, sizeof devices, devices, &got) == 0 &&
              got == sizeof(AudioObjectID) && devices[0] == 2,
          "one device");
    CFStringRef name = NULL;
    CHECK(Get(2, kAudioObjectPropertyName, kAudioObjectPropertyScopeGlobal, sizeof name, &name, &got) == 0 &&
              name != NULL && CFStringCompare(name, CFSTR("PS-3300 Call"), 0) == kCFCompareEqualTo,
          "device name");
    AudioValueRange rates[4];
    CHECK(Get(2, kAudioDevicePropertyAvailableNominalSampleRates, kAudioObjectPropertyScopeGlobal, sizeof rates, rates,
              &got) == 0 &&
              got == 2 * sizeof(AudioValueRange) && rates[0].mMinimum == 44100.0 && rates[1].mMinimum == 48000.0,
          "rates 44.1 and 48 kHz");
    AudioObjectID streams[4] = { 0 };
    CHECK(Get(2, kAudioDevicePropertyStreams, kAudioObjectPropertyScopeInput, sizeof streams, streams, &got) == 0 &&
              got == sizeof(AudioObjectID) && streams[0] == 3,
          "one input stream");
    CHECK(Get(2, kAudioDevicePropertyStreams, kAudioObjectPropertyScopeOutput, sizeof streams, streams, &got) == 0 &&
              got == sizeof(AudioObjectID) && streams[0] == 4,
          "one output stream");
    AudioStreamBasicDescription format;
    CHECK(Get(3, kAudioStreamPropertyVirtualFormat, kAudioObjectPropertyScopeGlobal, sizeof format, &format, &got) == 0 &&
              format.mChannelsPerFrame == 2 && format.mSampleRate == 48000.0 && format.mBitsPerChannel == 32,
          "input format 2 channels, 48 kHz, float");
    UInt32 direction = 9;
    CHECK(Get(3, kAudioStreamPropertyDirection, kAudioObjectPropertyScopeGlobal, sizeof direction, &direction, &got) == 0 &&
              direction == 1,
          "input stream direction");

    CHECK((*gDriver)->StartIO(gDriver, 2, 0) == 0, "start");
    enum { N = 512 };
    Float32 played[N * 2], heard[N * 2];
    for (int i = 0; i < N * 2; i++) {
        played[i] = (Float32)(i + 1) / (Float32)(N * 2);
    }
    Cycle(kAudioServerPlugInIOOperationWriteMix, 4, 1000.0, played, N);
    memset(heard, 0x7f, sizeof heard);
    Cycle(kAudioServerPlugInIOOperationReadInput, 3, 1000.0, heard, N);
    CHECK(memcmp(played, heard, sizeof played) == 0, "the input hears the output at the same sample time");
    Float32 zeros[N * 2];
    memset(zeros, 0, sizeof zeros);
    memset(heard, 0x7f, sizeof heard);
    Cycle(kAudioServerPlugInIOOperationReadInput, 3, 5000.0, heard, N);
    CHECK(memcmp(zeros, heard, sizeof heard) == 0, "silence where nothing was played");
    memset(heard, 0x7f, sizeof heard);
    Cycle(kAudioServerPlugInIOOperationReadInput, 3, 1000.0 + 16384.0, heard, N);
    CHECK(memcmp(zeros, heard, sizeof heard) == 0, "a ring period later the old frames are not played again");
    memset(heard, 0x7f, sizeof heard);
    Cycle(kAudioServerPlugInIOOperationReadInput, 3, -256.0, heard, N);
    CHECK(memcmp(zeros, heard, sizeof heard) == 0, "silence before the first frame");

    Float64 sampleTime = -1;
    UInt64 hostTime = 0, seed = 0;
    CHECK((*gDriver)->GetZeroTimeStamp(gDriver, 2, 0, &sampleTime, &hostTime, &seed) == 0 && sampleTime == 0.0 &&
              seed == 1,
          "first zero time stamp");
    usleep(400000);
    CHECK((*gDriver)->GetZeroTimeStamp(gDriver, 2, 0, &sampleTime, &hostTime, &seed) == 0 && sampleTime == 16384.0,
          "one ring period (16384 frames, 341 ms at 48 kHz) later");
    CHECK((*gDriver)->StopIO(gDriver, 2, 0) == 0, "stop");
    CHECK((*gDriver)->StopIO(gDriver, 2, 0) != 0, "stop when stopped is refused");

    AudioObjectPropertyAddress rate = { kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal,
                                        kAudioObjectPropertyElementMain };
    Float64 r = 96000.0;
    CHECK((*gDriver)->SetPropertyData(gDriver, 2, 0, &rate, 0, NULL, sizeof r, &r) != 0, "96 kHz refused");
    r = 44100.0;
    CHECK((*gDriver)->SetPropertyData(gDriver, 2, 0, &rate, 0, NULL, sizeof r, &r) == 0, "44.1 kHz asked for");
    for (int i = 0; i < 100 && gRequested == UINT64_MAX; i++) {
        usleep(10000);
    }
    Float64 now = 0;
    CHECK(Get(2, kAudioDevicePropertyNominalSampleRate, kAudioObjectPropertyScopeGlobal, sizeof now, &now, &got) == 0 &&
              now == 44100.0,
          "rate changed through the host");

    if (failures != 0) {
        fprintf(stderr, "%d check(s) failed\n", failures);
        return 1;
    }
    printf("selftest: all checks passed\n");
    return 0;
}
