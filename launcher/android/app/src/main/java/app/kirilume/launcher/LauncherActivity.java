package app.kirilume.launcher;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;

/**
 * NativeActivity with the hooks the Rust launcher needs that the stock
 * activity does not forward across JNI: system file picker results
 * (ACTION_OPEN_DOCUMENT) and copying the picked content URI into the
 * app-private data directory.
 */
public class LauncherActivity extends NativeActivity {
    private static final int REQUEST_PICK = 0x4b54;

    /** Set by onActivityResult: null = canceled, otherwise the picked URI. */
    public static volatile String pickedUri = null;
    /** Incremented whenever a picker result is delivered. */
    public static volatile long pickedSeq = 0L;

    /** Opens the system document picker (called from native code on any thread). */
    public void kirilumeStartPick() {
        runOnUiThread(() -> {
            try {
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("*/*");
                startActivityForResult(intent, REQUEST_PICK);
            } catch (Exception e) {
                pickedUri = null;
                pickedSeq++;
            }
        });
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (requestCode != REQUEST_PICK) {
            return;
        }
        String uri = null;
        if (resultCode == RESULT_OK && data != null) {
            Uri u = data.getData();
            if (u == null && data.getClipData() != null && data.getClipData().getItemCount() > 0) {
                u = data.getClipData().getItemAt(0).getUri();
            }
            if (u != null) {
                uri = u.toString();
            }
        }
        pickedUri = uri;
        pickedSeq++;
    }

    /**
     * Copies the picked content URI to {@code destDir/<stem>/<name>} and
     * returns the local file path, or null on failure.
     */
    public String kirilumePickCopy(String uriStr, String destDir) {
        try {
            Uri uri = Uri.parse(uriStr);
            String name = queryDisplayName(uri);
            if (name == null || name.isEmpty()) {
                String last = uri.getLastPathSegment();
                name = last == null || last.isEmpty() ? "game.xp3" : last;
                int slash = name.lastIndexOf('/');
                if (slash >= 0) {
                    name = name.substring(slash + 1);
                }
            }
            name = name.replaceAll("[\\/:*?\"<>|]", "_");
            String stem = name;
            int dot = name.lastIndexOf('.');
            if (dot > 0) {
                stem = name.substring(0, dot);
            }
            if (stem.isEmpty()) {
                stem = "game";
            }
            File root = new File(destDir);
            if (!root.exists() && !root.mkdirs()) {
                return null;
            }
            File dir = new File(root, stem);
            int n = 1;
            while (dir.exists()) {
                dir = new File(root, stem + "_" + (n++));
            }
            if (!dir.mkdirs()) {
                return null;
            }
            File out = new File(dir, name);
            InputStream in = getContentResolver().openInputStream(uri);
            if (in == null) {
                return null;
            }
            try (InputStream ins = in; FileOutputStream fos = new FileOutputStream(out)) {
                byte[] buf = new byte[65536];
                int r;
                while ((r = ins.read(buf)) > 0) {
                    fos.write(buf, 0, r);
                }
            }
            return out.getAbsolutePath();
        } catch (Exception e) {
            return null;
        }
    }

    private String queryDisplayName(Uri uri) {
        try (Cursor c = getContentResolver().query(
                uri, new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                int idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (idx >= 0) {
                    return c.getString(idx);
                }
            }
        } catch (Exception ignored) {
        }
        return null;
    }
}
