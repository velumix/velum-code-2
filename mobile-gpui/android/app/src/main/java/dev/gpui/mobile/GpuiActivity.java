package dev.gpui.mobile;

import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;

import androidx.core.splashscreen.SplashScreen;

import java.util.ArrayList;
import java.util.List;

/**
 * VelumCode Mobile GPUI Activity: loads libvelum_mobile_gpui.so, holds AndroidX
 * SplashScreen until GPUI is initialized, and routes soft keyboard + deep links.
 */
public class GpuiActivity extends GpuiInputActivity {
    private static volatile boolean sNativeLibLoaded = false;
    private static final Object sDeepLinkLock = new Object();
    private static final List<String> sPendingDeepLinks = new ArrayList<>();

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        SplashScreen splash = SplashScreen.installSplashScreen(this);

        if (!sNativeLibLoaded) {
            try {
                ActivityInfo ai = getPackageManager().getActivityInfo(
                        getComponentName(), PackageManager.GET_META_DATA);
                String libName = ai.metaData.getString("android.app.lib_name");
                if (libName != null) {
                    System.loadLibrary(libName);
                    sNativeLibLoaded = true;
                }
            } catch (PackageManager.NameNotFoundException e) {
                Log.e("GpuiActivity", "Missing android.app.lib_name", e);
            } catch (UnsatisfiedLinkError e) {
                sNativeLibLoaded = true;
            }
        }

        splash.setKeepOnScreenCondition(() -> !isNativeReady());
        super.onCreate(savedInstanceState);

        handleIntent(getIntent());
        flushPendingDeepLinks();
    }

    private boolean isNativeReady() {
        if (!sNativeLibLoaded) return false;
        try {
            boolean ready = nativeIsInitialized();
            if (ready) {
                flushPendingDeepLinks();
            }
            return ready;
        } catch (UnsatisfiedLinkError e) {
            return false;
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        if (intent != null) {
            setIntent(intent);
            handleIntent(intent);
        }
    }

    @Override
    protected void onDestroy() {
        super.onDestroy();
        if (isFinishing()) {
            // gpui-mobile pins AndroidPlatform in a process-wide OnceLock tied to
            // android_main's ThreadId; exit cleanly on finish so relaunches start fresh.
            android.os.Process.killProcess(android.os.Process.myPid());
        }
    }

    private static void handleIntent(Intent intent) {
        if (intent == null) return;
        Uri data = intent.getData();
        if (data != null) {
            deliverDeepLink(data.toString());
            return;
        }
        String usbUrl = intent.getStringExtra("muse_usb_url");
        if (usbUrl != null && !usbUrl.trim().isEmpty()) {
            deliverDeepLink(usbUrl);
        }
    }

    /**
     * Delivers a deep link or scanned QR payload to Rust. Queues until the
     * native library is loaded so cold-start intents are never lost.
     */
    public static void deliverDeepLink(String url) {
        if (url == null) return;
        String trimmed = url.trim();
        if (trimmed.isEmpty()) return;
        synchronized (sDeepLinkLock) {
            if (!sNativeLibLoaded) {
                sPendingDeepLinks.add(trimmed);
                return;
            }
        }
        try {
            nativeOnVelumDeepLink(trimmed);
        } catch (UnsatisfiedLinkError e) {
            synchronized (sDeepLinkLock) {
                sPendingDeepLinks.add(trimmed);
            }
        }
    }

    private static void flushPendingDeepLinks() {
        List<String> toSend;
        synchronized (sDeepLinkLock) {
            if (!sNativeLibLoaded || sPendingDeepLinks.isEmpty()) return;
            toSend = new ArrayList<>(sPendingDeepLinks);
            sPendingDeepLinks.clear();
        }
        for (int i = 0; i < toSend.size(); i++) {
            String url = toSend.get(i);
            try {
                nativeOnVelumDeepLink(url);
            } catch (UnsatisfiedLinkError e) {
                synchronized (sDeepLinkLock) {
                    for (int j = i; j < toSend.size(); j++) {
                        sPendingDeepLinks.add(toSend.get(j));
                    }
                }
                return;
            }
        }
    }

    private static native boolean nativeIsInitialized();
    private static native void nativeOnVelumDeepLink(String url);
}
