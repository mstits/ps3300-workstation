/*
 * PS-3300 Call: a loopback audio device for macOS, built as an AudioServerPlugIn (a HAL plug-in
 * that coreaudiod loads from /Library/Audio/Plug-Ins/HAL).
 *
 * What it is. One device, "PS-3300 Call", with a 2-channel output stream and a 2-channel input
 * stream at 44.1 or 48 kHz, 32-bit float. Whatever is played to its output comes back on its input
 * at the same sample time. The workstation's call output plays the synth to the output; a video
 * call (Zoom, Meet, Discord, OBS) picks "PS-3300 Call" as its microphone and reads the input.
 *
 * Why a loopback and not a shared-memory ring fed by the app. The plug-in runs inside the audio
 * server's sandbox: the SDK header (AudioServerPlugIn.h) says it may read only its own bundle and
 * write only to its cache and temp folders, and any Mach service it talks to must be listed in its
 * Info.plist. A shared ring with the app would need a named region both sides can open past that
 * sandbox, a protocol for who creates it, and code in the app to fill it on its own clock. As a
 * loopback, the app needs nothing new: it opens "PS-3300 Call" as an ordinary CoreAudio output,
 * the same way it opens any output, and the audio server moves the samples. The cost is one more
 * IO cycle of delay on the device's clock, measured with the workstation's latency test.
 *
 * Design. The driver is written against the Audio Server Plug-in interface (AudioServerPlugIn.h in
 * the macOS SDK). Its design follows Apple's sample code "Creating an Audio Server Driver Plug-in"
 * (NullAudio.c) in these points: the clock behind the zero time stamp, the start of IO, the change
 * of the sample rate, and the size of the ring and of the time stamp period. Apple's notice for that
 * sample is in THIRD-PARTY-NOTICES at the root of this repository. Objects: the plug-in (1), the
 * device (2), its input stream (3) and its output stream (4). There are no volume or mute controls:
 * the call app and the workstation each have their own level.
 *
 * The ring. WriteMix stores each output frame at (sample time mod ring size) and records the
 * sample time it belongs to; ReadInput copies a frame back only when its slot holds that same
 * sample time, and plays zeros otherwise. So the input is silent when nothing plays, and a
 * stopped writer never leaves a stale ring repeating to the call. Both run on the device's one IO
 * thread, so the ring needs no lock.
 *
 * How the stream ends, seen from either side:
 * - the last client stops IO (the app closes its output and the call app closes its input): the
 *   clock stops; the next StartIO clears the ring and starts a new time line;
 * - only the writer stops: the reader keeps running and reads zeros from the next unwritten frame;
 * - only the reader stops: the writer's frames are written and never read;
 * - a sample rate change (set from Audio MIDI Setup or by a client): the plug-in asks the host
 *   for a configuration change, the host stops IO, the rate changes, the host restarts IO;
 * - coreaudiod restarts (crash, `killall coreaudiod`, an install of this plug-in): every client
 *   of every device loses its streams, and the device comes back when the server has restarted;
 * - the bundle is removed and coreaudiod restarted: the device is gone until it is installed again.
 * The plug-in has no thread, no timer and no file of its own; nothing outlives the server process.
 */

#include <CoreAudio/AudioServerPlugIn.h>
#include <dispatch/dispatch.h>
#include <mach/mach_time.h>
#include <pthread.h>
#include <stdatomic.h>
#include <string.h>

#define kPlugIn 1
#define kDevice 2
#define kInputStream 3
#define kOutputStream 4

#define kDeviceName "PS-3300 Call"
#define kDeviceUID "PS3300Call_UID"
#define kModelUID "PS3300Call_ModelUID"
#define kManufacturer "PS-3300 Workstation"

#define kChannels 2
#define kBytesPerFrame (kChannels * sizeof(Float32))
/* Frames in the ring, and the period of the zero time stamp. */
#define kRingFrames 16384
#define kRateCount 2
static const Float64 kRates[kRateCount] = { 44100.0, 48000.0 };

static pthread_mutex_t gState = PTHREAD_MUTEX_INITIALIZER;
static AudioServerPlugInHostRef gHost = NULL;
static _Atomic UInt32 gRefCount = 0;
static Float64 gSampleRate = 48000.0;
static UInt64 gIOCount = 0;

/* Clock state: touched by StartIO with IO stopped, and by GetZeroTimeStamp on the IO thread. */
static Float64 gTicksPerSecond = 0.0;
static Float64 gTicksPerFrame = 0.0;
static UInt64 gAnchorHostTime = 0;
static UInt64 gPeriods = 0;

/* The loopback ring and, per slot, the sample time it holds plus one (0: never written). */
static Float32 gRing[kRingFrames * kChannels];
static UInt64 gStamp[kRingFrames];

static HRESULT QueryInterface(void *inDriver, REFIID inUUID, LPVOID *outInterface);
static ULONG AddRef(void *inDriver);
static ULONG Release(void *inDriver);
static OSStatus Initialize(AudioServerPlugInDriverRef inDriver, AudioServerPlugInHostRef inHost);
static OSStatus CreateDevice(AudioServerPlugInDriverRef inDriver, CFDictionaryRef inDescription,
                             const AudioServerPlugInClientInfo *inClientInfo, AudioObjectID *outDeviceObjectID);
static OSStatus DestroyDevice(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID);
static OSStatus AddDeviceClient(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                const AudioServerPlugInClientInfo *inClientInfo);
static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                   const AudioServerPlugInClientInfo *inClientInfo);
static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                                 UInt64 inChangeAction, void *inChangeInfo);
static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                               UInt64 inChangeAction, void *inChangeInfo);
static Boolean HasProperty(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID, pid_t inClientProcessID,
                           const AudioObjectPropertyAddress *inAddress);
static OSStatus IsPropertySettable(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                   pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                   Boolean *outIsSettable);
static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                    pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                    UInt32 inQualifierDataSize, const void *inQualifierData, UInt32 *outDataSize);
static OSStatus GetPropertyData(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                UInt32 inQualifierDataSize, const void *inQualifierData, UInt32 inDataSize,
                                UInt32 *outDataSize, void *outData);
static OSStatus SetPropertyData(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                UInt32 inQualifierDataSize, const void *inQualifierData, UInt32 inDataSize,
                                const void *inData);
static OSStatus StartIO(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID, UInt32 inClientID);
static OSStatus StopIO(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID, UInt32 inClientID);
static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                 UInt32 inClientID, Float64 *outSampleTime, UInt64 *outHostTime, UInt64 *outSeed);
static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                  UInt32 inClientID, UInt32 inOperationID, Boolean *outWillDo,
                                  Boolean *outWillDoInPlace);
static OSStatus BeginIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                 UInt32 inClientID, UInt32 inOperationID, UInt32 inIOBufferFrameSize,
                                 const AudioServerPlugInIOCycleInfo *inIOCycleInfo);
static OSStatus DoIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                              AudioObjectID inStreamObjectID, UInt32 inClientID, UInt32 inOperationID,
                              UInt32 inIOBufferFrameSize, const AudioServerPlugInIOCycleInfo *inIOCycleInfo,
                              void *ioMainBuffer, void *ioSecondaryBuffer);
static OSStatus EndIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                               UInt32 inClientID, UInt32 inOperationID, UInt32 inIOBufferFrameSize,
                               const AudioServerPlugInIOCycleInfo *inIOCycleInfo);

static AudioServerPlugInDriverInterface gInterface = {
    NULL,
    QueryInterface,
    AddRef,
    Release,
    Initialize,
    CreateDevice,
    DestroyDevice,
    AddDeviceClient,
    RemoveDeviceClient,
    PerformDeviceConfigurationChange,
    AbortDeviceConfigurationChange,
    HasProperty,
    IsPropertySettable,
    GetPropertyDataSize,
    GetPropertyData,
    SetPropertyData,
    StartIO,
    StopIO,
    GetZeroTimeStamp,
    WillDoIOOperation,
    BeginIOOperation,
    DoIOOperation,
    EndIOOperation,
};
static AudioServerPlugInDriverInterface *gInterfacePtr = &gInterface;
static AudioServerPlugInDriverRef gDriverRef = &gInterfacePtr;

/* The factory named in Info.plist under CFPlugInFactories. */
void *PS3300Call_Create(CFAllocatorRef inAllocator, CFUUIDRef inRequestedTypeUUID);

void *PS3300Call_Create(CFAllocatorRef inAllocator, CFUUIDRef inRequestedTypeUUID) {
    (void)inAllocator;
    if (CFEqual(inRequestedTypeUUID, kAudioServerPlugInTypeUUID)) {
        return gDriverRef;
    }
    return NULL;
}

static HRESULT QueryInterface(void *inDriver, REFIID inUUID, LPVOID *outInterface) {
    if (inDriver != gDriverRef || outInterface == NULL) {
        return kAudioHardwareBadObjectError;
    }
    CFUUIDRef asked = CFUUIDCreateFromUUIDBytes(NULL, inUUID);
    if (asked == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    HRESULT result = E_NOINTERFACE;
    if (CFEqual(asked, IUnknownUUID) || CFEqual(asked, kAudioServerPlugInDriverInterfaceUUID)) {
        atomic_fetch_add(&gRefCount, 1);
        *outInterface = gDriverRef;
        result = S_OK;
    }
    CFRelease(asked);
    return result;
}

static ULONG AddRef(void *inDriver) {
    if (inDriver != gDriverRef) {
        return 0;
    }
    return atomic_fetch_add(&gRefCount, 1) + 1;
}

static ULONG Release(void *inDriver) {
    if (inDriver != gDriverRef) {
        return 0;
    }
    UInt32 now = atomic_load(&gRefCount);
    while (now > 0 && !atomic_compare_exchange_weak(&gRefCount, &now, now - 1)) {
    }
    return now > 0 ? now - 1 : 0;
}

static void SetRateLocked(Float64 rate) {
    gSampleRate = rate;
    gTicksPerFrame = gTicksPerSecond / rate;
}

static OSStatus Initialize(AudioServerPlugInDriverRef inDriver, AudioServerPlugInHostRef inHost) {
    if (inDriver != gDriverRef) {
        return kAudioHardwareBadObjectError;
    }
    mach_timebase_info_data_t base;
    mach_timebase_info(&base);
    pthread_mutex_lock(&gState);
    gHost = inHost;
    gTicksPerSecond = 1.0e9 * (Float64)base.denom / (Float64)base.numer;
    SetRateLocked(gSampleRate);
    pthread_mutex_unlock(&gState);
    return kAudioHardwareNoError;
}

static OSStatus CreateDevice(AudioServerPlugInDriverRef inDriver, CFDictionaryRef inDescription,
                             const AudioServerPlugInClientInfo *inClientInfo, AudioObjectID *outDeviceObjectID) {
    (void)inDriver; (void)inDescription; (void)inClientInfo; (void)outDeviceObjectID;
    return kAudioHardwareUnsupportedOperationError;
}

static OSStatus DestroyDevice(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID) {
    (void)inDriver; (void)inDeviceObjectID;
    return kAudioHardwareUnsupportedOperationError;
}

static OSStatus AddDeviceClient(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                const AudioServerPlugInClientInfo *inClientInfo) {
    (void)inClientInfo;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    return kAudioHardwareNoError;
}

static OSStatus RemoveDeviceClient(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                   const AudioServerPlugInClientInfo *inClientInfo) {
    (void)inClientInfo;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    return kAudioHardwareNoError;
}

/* The change action carries the new rate's index into kRates. */
static OSStatus PerformDeviceConfigurationChange(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                                 UInt64 inChangeAction, void *inChangeInfo) {
    (void)inChangeInfo;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    if (inChangeAction >= kRateCount) {
        return kAudioHardwareBadObjectError;
    }
    pthread_mutex_lock(&gState);
    SetRateLocked(kRates[inChangeAction]);
    pthread_mutex_unlock(&gState);
    return kAudioHardwareNoError;
}

static OSStatus AbortDeviceConfigurationChange(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                               UInt64 inChangeAction, void *inChangeInfo) {
    (void)inDriver; (void)inDeviceObjectID; (void)inChangeAction; (void)inChangeInfo;
    return kAudioHardwareNoError;
}

static int RateIndex(Float64 rate) {
    for (int i = 0; i < kRateCount; i++) {
        if (rate == kRates[i]) {
            return i;
        }
    }
    return -1;
}

static AudioStreamBasicDescription Format(Float64 rate) {
    AudioStreamBasicDescription f;
    memset(&f, 0, sizeof f);
    f.mSampleRate = rate;
    f.mFormatID = kAudioFormatLinearPCM;
    f.mFormatFlags = kAudioFormatFlagsNativeFloatPacked;
    f.mBytesPerPacket = kBytesPerFrame;
    f.mFramesPerPacket = 1;
    f.mBytesPerFrame = kBytesPerFrame;
    f.mChannelsPerFrame = kChannels;
    f.mBitsPerChannel = 32;
    return f;
}

/* Ask the host to change the rate; it calls PerformDeviceConfigurationChange with IO stopped. */
static OSStatus RequestRate(Float64 rate) {
    int index = RateIndex(rate);
    if (index < 0) {
        return kAudioDeviceUnsupportedFormatError;
    }
    pthread_mutex_lock(&gState);
    Float64 now = gSampleRate;
    AudioServerPlugInHostRef host = gHost;
    pthread_mutex_unlock(&gState);
    if (rate != now && host != NULL) {
        dispatch_async(dispatch_get_global_queue(DISPATCH_QUEUE_PRIORITY_DEFAULT, 0), ^{
            host->RequestDeviceConfigurationChange(host, kDevice, (UInt64)index, NULL);
        });
    }
    return kAudioHardwareNoError;
}

static Boolean IsStream(AudioObjectID id) {
    return id == kInputStream || id == kOutputStream;
}

static Boolean HasProperty(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID, pid_t inClientProcessID,
                           const AudioObjectPropertyAddress *inAddress) {
    (void)inClientProcessID;
    if (inDriver != gDriverRef || inAddress == NULL) {
        return false;
    }
    UInt32 size = 0;
    return GetPropertyDataSize(inDriver, inObjectID, 0, inAddress, 0, NULL, &size) == kAudioHardwareNoError;
}

static OSStatus IsPropertySettable(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                   pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                   Boolean *outIsSettable) {
    if (inDriver != gDriverRef || inAddress == NULL || outIsSettable == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    if (!HasProperty(inDriver, inObjectID, inClientProcessID, inAddress)) {
        return kAudioHardwareUnknownPropertyError;
    }
    Boolean settable = false;
    if (inObjectID == kDevice && inAddress->mSelector == kAudioDevicePropertyNominalSampleRate) {
        settable = true;
    }
    if (IsStream(inObjectID) && (inAddress->mSelector == kAudioStreamPropertyVirtualFormat ||
                                 inAddress->mSelector == kAudioStreamPropertyPhysicalFormat)) {
        settable = true;
    }
    *outIsSettable = settable;
    return kAudioHardwareNoError;
}

/* How many streams a device-level property lists in this scope. */
static UInt32 StreamCount(AudioObjectPropertyScope scope) {
    if (scope == kAudioObjectPropertyScopeInput || scope == kAudioObjectPropertyScopeOutput) {
        return 1;
    }
    return 2;
}

static UInt32 FillStreams(AudioObjectPropertyScope scope, AudioObjectID *ids, UInt32 room) {
    UInt32 n = 0;
    if (scope != kAudioObjectPropertyScopeOutput && n < room) {
        ids[n++] = kInputStream;
    }
    if (scope != kAudioObjectPropertyScopeInput && n < room) {
        ids[n++] = kOutputStream;
    }
    return n;
}

static OSStatus GetPropertyDataSize(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                    pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                    UInt32 inQualifierDataSize, const void *inQualifierData, UInt32 *outDataSize) {
    (void)inClientProcessID; (void)inQualifierDataSize; (void)inQualifierData;
    if (inDriver != gDriverRef || inAddress == NULL || outDataSize == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    AudioObjectPropertySelector s = inAddress->mSelector;
    switch (inObjectID) {
    case kPlugIn:
        switch (s) {
        case kAudioObjectPropertyBaseClass:
        case kAudioObjectPropertyClass:
            *outDataSize = sizeof(AudioClassID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwner:
        case kAudioPlugInPropertyTranslateUIDToDevice:
            *outDataSize = sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyManufacturer:
        case kAudioPlugInPropertyResourceBundle:
            *outDataSize = sizeof(CFStringRef);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwnedObjects:
        case kAudioPlugInPropertyDeviceList:
            *outDataSize = sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        default:
            return kAudioHardwareUnknownPropertyError;
        }
    case kDevice:
        switch (s) {
        case kAudioObjectPropertyBaseClass:
        case kAudioObjectPropertyClass:
            *outDataSize = sizeof(AudioClassID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwner:
            *outDataSize = sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyName:
        case kAudioObjectPropertyManufacturer:
        case kAudioDevicePropertyDeviceUID:
        case kAudioDevicePropertyModelUID:
            *outDataSize = sizeof(CFStringRef);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwnedObjects:
        case kAudioDevicePropertyStreams:
            *outDataSize = StreamCount(inAddress->mScope) * sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyControlList:
            *outDataSize = 0;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyTransportType:
        case kAudioDevicePropertyClockDomain:
        case kAudioDevicePropertyDeviceIsAlive:
        case kAudioDevicePropertyDeviceIsRunning:
        case kAudioDevicePropertyDeviceCanBeDefaultDevice:
        case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
        case kAudioDevicePropertyLatency:
        case kAudioDevicePropertySafetyOffset:
        case kAudioDevicePropertyIsHidden:
        case kAudioDevicePropertyZeroTimeStampPeriod:
            *outDataSize = sizeof(UInt32);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyRelatedDevices:
            *outDataSize = sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyNominalSampleRate:
            *outDataSize = sizeof(Float64);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyAvailableNominalSampleRates:
            *outDataSize = kRateCount * sizeof(AudioValueRange);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyPreferredChannelsForStereo:
            *outDataSize = 2 * sizeof(UInt32);
            return kAudioHardwareNoError;
        default:
            return kAudioHardwareUnknownPropertyError;
        }
    case kInputStream:
    case kOutputStream:
        switch (s) {
        case kAudioObjectPropertyBaseClass:
        case kAudioObjectPropertyClass:
            *outDataSize = sizeof(AudioClassID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwner:
            *outDataSize = sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwnedObjects:
            *outDataSize = 0;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyIsActive:
        case kAudioStreamPropertyDirection:
        case kAudioStreamPropertyTerminalType:
        case kAudioStreamPropertyStartingChannel:
        case kAudioStreamPropertyLatency:
            *outDataSize = sizeof(UInt32);
            return kAudioHardwareNoError;
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat:
            *outDataSize = sizeof(AudioStreamBasicDescription);
            return kAudioHardwareNoError;
        case kAudioStreamPropertyAvailableVirtualFormats:
        case kAudioStreamPropertyAvailablePhysicalFormats:
            *outDataSize = kRateCount * sizeof(AudioStreamRangedDescription);
            return kAudioHardwareNoError;
        default:
            return kAudioHardwareUnknownPropertyError;
        }
    default:
        return kAudioHardwareBadObjectError;
    }
}

#define NEED(type)                                   \
    do {                                             \
        if (inDataSize < sizeof(type)) {             \
            return kAudioHardwareBadPropertySizeError; \
        }                                            \
        *outDataSize = sizeof(type);                 \
    } while (0)

static OSStatus GetPropertyData(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                UInt32 inQualifierDataSize, const void *inQualifierData, UInt32 inDataSize,
                                UInt32 *outDataSize, void *outData) {
    (void)inClientProcessID;
    if (inDriver != gDriverRef || inAddress == NULL || outDataSize == NULL || outData == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    AudioObjectPropertySelector s = inAddress->mSelector;
    switch (inObjectID) {
    case kPlugIn:
        switch (s) {
        case kAudioObjectPropertyBaseClass:
            NEED(AudioClassID);
            *(AudioClassID *)outData = kAudioObjectClassID;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyClass:
            NEED(AudioClassID);
            *(AudioClassID *)outData = kAudioPlugInClassID;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwner:
            NEED(AudioObjectID);
            *(AudioObjectID *)outData = kAudioObjectUnknown;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyManufacturer:
            NEED(CFStringRef);
            *(CFStringRef *)outData = CFSTR(kManufacturer);
            return kAudioHardwareNoError;
        case kAudioPlugInPropertyResourceBundle:
            NEED(CFStringRef);
            *(CFStringRef *)outData = CFSTR("");
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwnedObjects:
        case kAudioPlugInPropertyDeviceList:
            if (inDataSize < sizeof(AudioObjectID)) {
                *outDataSize = 0;
                return kAudioHardwareNoError;
            }
            *(AudioObjectID *)outData = kDevice;
            *outDataSize = sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioPlugInPropertyTranslateUIDToDevice: {
            NEED(AudioObjectID);
            AudioObjectID found = kAudioObjectUnknown;
            if (inQualifierDataSize == sizeof(CFStringRef) && inQualifierData != NULL) {
                CFStringRef uid = *(const CFStringRef *)inQualifierData;
                if (uid != NULL && CFStringCompare(uid, CFSTR(kDeviceUID), 0) == kCFCompareEqualTo) {
                    found = kDevice;
                }
            }
            *(AudioObjectID *)outData = found;
            return kAudioHardwareNoError;
        }
        default:
            return kAudioHardwareUnknownPropertyError;
        }
    case kDevice:
        switch (s) {
        case kAudioObjectPropertyBaseClass:
            NEED(AudioClassID);
            *(AudioClassID *)outData = kAudioObjectClassID;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyClass:
            NEED(AudioClassID);
            *(AudioClassID *)outData = kAudioDeviceClassID;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwner:
            NEED(AudioObjectID);
            *(AudioObjectID *)outData = kPlugIn;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyName:
            NEED(CFStringRef);
            *(CFStringRef *)outData = CFSTR(kDeviceName);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyManufacturer:
            NEED(CFStringRef);
            *(CFStringRef *)outData = CFSTR(kManufacturer);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyDeviceUID:
            NEED(CFStringRef);
            *(CFStringRef *)outData = CFSTR(kDeviceUID);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyModelUID:
            NEED(CFStringRef);
            *(CFStringRef *)outData = CFSTR(kModelUID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwnedObjects:
        case kAudioDevicePropertyStreams:
            *outDataSize = FillStreams(inAddress->mScope, (AudioObjectID *)outData,
                                       inDataSize / sizeof(AudioObjectID)) * sizeof(AudioObjectID);
            return kAudioHardwareNoError;
        case kAudioObjectPropertyControlList:
            *outDataSize = 0;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyTransportType:
            NEED(UInt32);
            *(UInt32 *)outData = kAudioDeviceTransportTypeVirtual;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyRelatedDevices:
            NEED(AudioObjectID);
            *(AudioObjectID *)outData = kDevice;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyClockDomain:
        case kAudioDevicePropertyLatency:
        case kAudioDevicePropertySafetyOffset:
        case kAudioDevicePropertyIsHidden:
        case kAudioDevicePropertyDeviceCanBeDefaultSystemDevice:
            NEED(UInt32);
            *(UInt32 *)outData = 0;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyDeviceIsAlive:
            NEED(UInt32);
            *(UInt32 *)outData = 1;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyDeviceIsRunning:
            NEED(UInt32);
            pthread_mutex_lock(&gState);
            *(UInt32 *)outData = gIOCount > 0 ? 1 : 0;
            pthread_mutex_unlock(&gState);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyDeviceCanBeDefaultDevice:
            /* A call app may make it the default input; it never takes the system's speakers. */
            NEED(UInt32);
            *(UInt32 *)outData = inAddress->mScope == kAudioObjectPropertyScopeInput ? 1 : 0;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyZeroTimeStampPeriod:
            NEED(UInt32);
            *(UInt32 *)outData = kRingFrames;
            return kAudioHardwareNoError;
        case kAudioDevicePropertyNominalSampleRate:
            NEED(Float64);
            pthread_mutex_lock(&gState);
            *(Float64 *)outData = gSampleRate;
            pthread_mutex_unlock(&gState);
            return kAudioHardwareNoError;
        case kAudioDevicePropertyAvailableNominalSampleRates: {
            UInt32 n = inDataSize / sizeof(AudioValueRange);
            if (n > kRateCount) {
                n = kRateCount;
            }
            AudioValueRange *r = (AudioValueRange *)outData;
            for (UInt32 i = 0; i < n; i++) {
                r[i].mMinimum = kRates[i];
                r[i].mMaximum = kRates[i];
            }
            *outDataSize = n * sizeof(AudioValueRange);
            return kAudioHardwareNoError;
        }
        case kAudioDevicePropertyPreferredChannelsForStereo:
            if (inDataSize < 2 * sizeof(UInt32)) {
                return kAudioHardwareBadPropertySizeError;
            }
            ((UInt32 *)outData)[0] = 1;
            ((UInt32 *)outData)[1] = 2;
            *outDataSize = 2 * sizeof(UInt32);
            return kAudioHardwareNoError;
        default:
            return kAudioHardwareUnknownPropertyError;
        }
    case kInputStream:
    case kOutputStream:
        switch (s) {
        case kAudioObjectPropertyBaseClass:
            NEED(AudioClassID);
            *(AudioClassID *)outData = kAudioObjectClassID;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyClass:
            NEED(AudioClassID);
            *(AudioClassID *)outData = kAudioStreamClassID;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwner:
            NEED(AudioObjectID);
            *(AudioObjectID *)outData = kDevice;
            return kAudioHardwareNoError;
        case kAudioObjectPropertyOwnedObjects:
            *outDataSize = 0;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyIsActive:
            NEED(UInt32);
            *(UInt32 *)outData = 1;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyDirection:
            /* 1 is input, 0 is output. */
            NEED(UInt32);
            *(UInt32 *)outData = inObjectID == kInputStream ? 1 : 0;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyTerminalType:
            NEED(UInt32);
            *(UInt32 *)outData = inObjectID == kInputStream ? kAudioStreamTerminalTypeMicrophone
                                                            : kAudioStreamTerminalTypeSpeaker;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyStartingChannel:
            NEED(UInt32);
            *(UInt32 *)outData = 1;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyLatency:
            NEED(UInt32);
            *(UInt32 *)outData = 0;
            return kAudioHardwareNoError;
        case kAudioStreamPropertyVirtualFormat:
        case kAudioStreamPropertyPhysicalFormat:
            NEED(AudioStreamBasicDescription);
            pthread_mutex_lock(&gState);
            *(AudioStreamBasicDescription *)outData = Format(gSampleRate);
            pthread_mutex_unlock(&gState);
            return kAudioHardwareNoError;
        case kAudioStreamPropertyAvailableVirtualFormats:
        case kAudioStreamPropertyAvailablePhysicalFormats: {
            UInt32 n = inDataSize / sizeof(AudioStreamRangedDescription);
            if (n > kRateCount) {
                n = kRateCount;
            }
            AudioStreamRangedDescription *r = (AudioStreamRangedDescription *)outData;
            for (UInt32 i = 0; i < n; i++) {
                r[i].mFormat = Format(kRates[i]);
                r[i].mSampleRateRange.mMinimum = kRates[i];
                r[i].mSampleRateRange.mMaximum = kRates[i];
            }
            *outDataSize = n * sizeof(AudioStreamRangedDescription);
            return kAudioHardwareNoError;
        }
        default:
            return kAudioHardwareUnknownPropertyError;
        }
    default:
        return kAudioHardwareBadObjectError;
    }
}

static OSStatus SetPropertyData(AudioServerPlugInDriverRef inDriver, AudioObjectID inObjectID,
                                pid_t inClientProcessID, const AudioObjectPropertyAddress *inAddress,
                                UInt32 inQualifierDataSize, const void *inQualifierData, UInt32 inDataSize,
                                const void *inData) {
    (void)inClientProcessID; (void)inQualifierDataSize; (void)inQualifierData;
    if (inDriver != gDriverRef || inAddress == NULL || inData == NULL) {
        return kAudioHardwareIllegalOperationError;
    }
    if (inObjectID == kDevice && inAddress->mSelector == kAudioDevicePropertyNominalSampleRate) {
        if (inDataSize != sizeof(Float64)) {
            return kAudioHardwareBadPropertySizeError;
        }
        return RequestRate(*(const Float64 *)inData);
    }
    if (IsStream(inObjectID) && (inAddress->mSelector == kAudioStreamPropertyVirtualFormat ||
                                 inAddress->mSelector == kAudioStreamPropertyPhysicalFormat)) {
        if (inDataSize != sizeof(AudioStreamBasicDescription)) {
            return kAudioHardwareBadPropertySizeError;
        }
        const AudioStreamBasicDescription *f = (const AudioStreamBasicDescription *)inData;
        AudioStreamBasicDescription want = Format(f->mSampleRate);
        if (f->mFormatID != want.mFormatID || f->mFormatFlags != want.mFormatFlags ||
            f->mChannelsPerFrame != want.mChannelsPerFrame || f->mBitsPerChannel != want.mBitsPerChannel ||
            f->mBytesPerFrame != want.mBytesPerFrame || f->mFramesPerPacket != want.mFramesPerPacket) {
            return kAudioDeviceUnsupportedFormatError;
        }
        return RequestRate(f->mSampleRate);
    }
    if (HasProperty(inDriver, inObjectID, inClientProcessID, inAddress)) {
        return kAudioHardwareUnsupportedOperationError;
    }
    return kAudioHardwareUnknownPropertyError;
}

static OSStatus StartIO(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID, UInt32 inClientID) {
    (void)inClientID;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    pthread_mutex_lock(&gState);
    if (gIOCount == UINT64_MAX) {
        pthread_mutex_unlock(&gState);
        return kAudioHardwareIllegalOperationError;
    }
    if (gIOCount == 0) {
        memset(gRing, 0, sizeof gRing);
        memset(gStamp, 0, sizeof gStamp);
        gPeriods = 0;
        gAnchorHostTime = mach_absolute_time();
    }
    gIOCount++;
    pthread_mutex_unlock(&gState);
    return kAudioHardwareNoError;
}

static OSStatus StopIO(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID, UInt32 inClientID) {
    (void)inClientID;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    pthread_mutex_lock(&gState);
    if (gIOCount == 0) {
        pthread_mutex_unlock(&gState);
        return kAudioHardwareNotRunningError;
    }
    gIOCount--;
    pthread_mutex_unlock(&gState);
    return kAudioHardwareNoError;
}

/* One time stamp per ring period, placed on the host clock at the nominal rate. */
static OSStatus GetZeroTimeStamp(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                 UInt32 inClientID, Float64 *outSampleTime, UInt64 *outHostTime, UInt64 *outSeed) {
    (void)inClientID;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    Float64 ticksPerPeriod = gTicksPerFrame * kRingFrames;
    UInt64 now = mach_absolute_time();
    while ((Float64)gAnchorHostTime + (Float64)(gPeriods + 1) * ticksPerPeriod <= (Float64)now) {
        gPeriods++;
    }
    *outSampleTime = (Float64)gPeriods * kRingFrames;
    *outHostTime = gAnchorHostTime + (UInt64)((Float64)gPeriods * ticksPerPeriod);
    *outSeed = 1;
    return kAudioHardwareNoError;
}

static OSStatus WillDoIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                  UInt32 inClientID, UInt32 inOperationID, Boolean *outWillDo,
                                  Boolean *outWillDoInPlace) {
    (void)inClientID;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    Boolean doIt = inOperationID == kAudioServerPlugInIOOperationReadInput ||
                   inOperationID == kAudioServerPlugInIOOperationWriteMix;
    if (outWillDo != NULL) {
        *outWillDo = doIt;
    }
    if (outWillDoInPlace != NULL) {
        *outWillDoInPlace = true;
    }
    return kAudioHardwareNoError;
}

static OSStatus BeginIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                                 UInt32 inClientID, UInt32 inOperationID, UInt32 inIOBufferFrameSize,
                                 const AudioServerPlugInIOCycleInfo *inIOCycleInfo) {
    (void)inClientID; (void)inOperationID; (void)inIOBufferFrameSize; (void)inIOCycleInfo;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    return kAudioHardwareNoError;
}

/* Sample times before the first period (negative on the first cycles) are skipped or silent. */
static void WriteRing(const Float32 *in, UInt32 frames, Float64 sampleTime) {
    SInt64 start = (SInt64)sampleTime;
    for (UInt32 i = 0; i < frames; i++) {
        if (start + (SInt64)i < 0) {
            continue;
        }
        UInt64 t = (UInt64)(start + (SInt64)i);
        UInt32 slot = (UInt32)(t % kRingFrames);
        memcpy(&gRing[slot * kChannels], &in[i * kChannels], kBytesPerFrame);
        gStamp[slot] = t + 1;
    }
}

static void ReadRing(Float32 *out, UInt32 frames, Float64 sampleTime) {
    SInt64 start = (SInt64)sampleTime;
    for (UInt32 i = 0; i < frames; i++) {
        SInt64 at = start + (SInt64)i;
        UInt64 t = at < 0 ? 0 : (UInt64)at;
        UInt32 slot = (UInt32)(t % kRingFrames);
        if (at >= 0 && gStamp[slot] == t + 1) {
            memcpy(&out[i * kChannels], &gRing[slot * kChannels], kBytesPerFrame);
        } else {
            memset(&out[i * kChannels], 0, kBytesPerFrame);
        }
    }
}

static OSStatus DoIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                              AudioObjectID inStreamObjectID, UInt32 inClientID, UInt32 inOperationID,
                              UInt32 inIOBufferFrameSize, const AudioServerPlugInIOCycleInfo *inIOCycleInfo,
                              void *ioMainBuffer, void *ioSecondaryBuffer) {
    (void)inClientID; (void)ioSecondaryBuffer;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    if (ioMainBuffer == NULL || inIOCycleInfo == NULL) {
        return kAudioHardwareNoError;
    }
    if (inOperationID == kAudioServerPlugInIOOperationWriteMix && inStreamObjectID == kOutputStream) {
        WriteRing((const Float32 *)ioMainBuffer, inIOBufferFrameSize, inIOCycleInfo->mOutputTime.mSampleTime);
    } else if (inOperationID == kAudioServerPlugInIOOperationReadInput && inStreamObjectID == kInputStream) {
        ReadRing((Float32 *)ioMainBuffer, inIOBufferFrameSize, inIOCycleInfo->mInputTime.mSampleTime);
    }
    return kAudioHardwareNoError;
}

static OSStatus EndIOOperation(AudioServerPlugInDriverRef inDriver, AudioObjectID inDeviceObjectID,
                               UInt32 inClientID, UInt32 inOperationID, UInt32 inIOBufferFrameSize,
                               const AudioServerPlugInIOCycleInfo *inIOCycleInfo) {
    (void)inClientID; (void)inOperationID; (void)inIOBufferFrameSize; (void)inIOCycleInfo;
    if (inDriver != gDriverRef || inDeviceObjectID != kDevice) {
        return kAudioHardwareBadObjectError;
    }
    return kAudioHardwareNoError;
}
