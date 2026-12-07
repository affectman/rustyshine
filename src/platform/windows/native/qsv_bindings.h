#include "sdk/vpl/mfxvideo.h"
#include "sdk/vpl/mfxdispatcher.h"
enum { RS_MFX_MAP_WRITE = MFX_MAP_WRITE };
typedef __typeof__(&MFXLoad) RsMFXLoad;
typedef __typeof__(&MFXUnload) RsMFXUnload;
typedef __typeof__(&MFXCreateConfig) RsMFXCreateConfig;
typedef __typeof__(&MFXSetConfigFilterProperty) RsMFXSetConfigFilterProperty;
typedef __typeof__(&MFXCreateSession) RsMFXCreateSession;
typedef __typeof__(&MFXClose) RsMFXClose;
typedef __typeof__(&MFXVideoCORE_SetHandle) RsMFXVideoCORE_SetHandle;
typedef __typeof__(&MFXVideoENCODE_Init) RsMFXVideoENCODE_Init;
typedef __typeof__(&MFXVideoENCODE_Close) RsMFXVideoENCODE_Close;
typedef __typeof__(&MFXVideoENCODE_EncodeFrameAsync) RsMFXVideoENCODE_EncodeFrameAsync;
typedef __typeof__(&MFXVideoCORE_SyncOperation) RsMFXVideoCORE_SyncOperation;
typedef __typeof__(&MFXMemory_GetSurfaceForEncode) RsMFXMemory_GetSurfaceForEncode;
