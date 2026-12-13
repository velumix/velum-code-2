package dev.gpui.mobile;

import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.os.Build;

/** Minimal JNI bridge for VelumCode Mobile (clipboard paste + device model). */
public final class VelumBridge {
    private VelumBridge() {}

    public static String getClipboardText(Context context) {
        try {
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
