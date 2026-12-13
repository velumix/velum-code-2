package dev.gpui.mobile;

import android.content.Intent;
import android.content.pm.ActivityInfo;
import android.content.pm.PackageManager;
import android.net.Uri;
import android.os.Bundle;
import android.util.Log;

import androidx.core.splashscreen.SplashScreen;

/**
 * VelumCode Mobile GPUI Activity: loads libvelum_mobile_gpui.so, holds AndroidX
 * SplashScreen until GPUI is initialized, and routes soft keyboard + deep links.
 */
public class GpuiActivity extends GpuiInputActivity {
    private static volatile boolean sNativeLibLoaded = false;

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
    }

    private boolean isNativeReady() {
        if (!sNativeLibLoaded) return false;
        try {
            return nativeIsInitialized();
        } catch (UnsatisfiedLinkError e) {
            return false;
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        Uri data = intent.getData();
        if (data != null) {
            try {
                nativeOnDeepLink(data.toString());
            } catch (UnsatisfiedLinkError ignored) {}
        }
    }

    private static native boolean nativeIsInitialized();
    private static native void nativeOnDeepLink(String url);
}
