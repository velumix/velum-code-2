package dev.gpui.mobile;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.os.Build;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;

import com.google.mlkit.vision.barcode.common.Barcode;
import com.google.mlkit.vision.codescanner.GmsBarcodeScanner;
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions;
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning;

/** JNI bridge for VelumCode Mobile (clipboard, device model, native QR scanner). */
public final class VelumBridge {
    private static final String TAG = "VelumBridge";

    private VelumBridge() {}

    public static String getClipboardText(Context context) {
        try {
            if (context == null) return "";
            ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm == null || !cm.hasPrimaryClip()) return "";
            ClipData clip = cm.getPrimaryClip();
            if (clip == null || clip.getItemCount() == 0) return "";
            CharSequence seq = clip.getItemAt(0).coerceToText(context);
            return seq == null ? "" : seq.toString();
        } catch (Throwable t) {
            return "";
        }
    }

    public static boolean setClipboardText(final Context context, final String text) {
        try {
            if (context == null) return false;
            final String value = text == null ? "" : text;
            if (Looper.myLooper() == Looper.getMainLooper()) {
                return writeClipboardSync(context, value);
            }
            new Handler(Looper.getMainLooper()).post(() -> writeClipboardSync(context, value));
            return true;
        } catch (Throwable t) {
            Log.w(TAG, "setClipboardText failed", t);
            return false;
        }
    }

    private static boolean writeClipboardSync(Context context, String value) {
        try {
            ClipboardManager cm = (ClipboardManager) context.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm == null) return false;
            cm.setPrimaryClip(ClipData.newPlainText("VelumCode", value));
            return true;
        } catch (Throwable t) {
            Log.w(TAG, "writeClipboardSync failed", t);
            return false;
        }
    }

    /**
     * Launches Google Play Services' zero-permission QR code scanner and forwards
     * the scanned payload to {@link GpuiActivity#deliverDeepLink(String)}.
     *
     * @return Empty string when the scanner starts, or a user-facing error message.
     */
    public static String startQrScan(final Activity activity) {
        if (activity == null) {
            return "Android activity is unavailable.";
        }
        try {
            final GmsBarcodeScannerOptions options = new GmsBarcodeScannerOptions.Builder()
                    .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
                    .enableAutoZoom()
                    .build();
            final GmsBarcodeScanner scanner = GmsBarcodeScanning.getClient(activity, options);
            activity.runOnUiThread(() -> {
                try {
                    scanner.startScan()
                            .addOnSuccessListener(barcode -> {
                                if (barcode != null) {
                                    String rawValue = barcode.getRawValue();
                                    if (rawValue != null && !rawValue.trim().isEmpty()) {
                                        GpuiActivity.deliverDeepLink(rawValue.trim());
                                    }
                                }
                            })
                            .addOnFailureListener(e ->
                                    Log.w(TAG, "QR scan failed: " + e.getMessage()));
                } catch (Throwable t) {
                    Log.e(TAG, "Failed to launch QR scanner", t);
                }
            });
            return "";
        } catch (Throwable t) {
            Log.e(TAG, "QR scanner unavailable", t);
            return "QR scanner unavailable (Google Play Services required).";
        }
    }

    public static String getDeviceModel() {
        String m = Build.MODEL;
        String b = Build.MANUFACTURER;
        if (m == null || m.isEmpty()) return "Android";
        if (b != null && !b.isEmpty() && !m.toLowerCase().startsWith(b.toLowerCase())) {
            return b.substring(0, 1).toUpperCase() + b.substring(1) + " " + m;
        }
        return m;
    }
}
