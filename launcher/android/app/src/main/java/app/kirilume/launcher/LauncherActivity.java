package app.kirilume.launcher;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Environment;
import android.provider.DocumentsContract;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.text.Editable;
import android.text.InputType;
import android.text.TextWatcher;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.inputmethod.BaseInputConnection;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputMethodManager;
import android.widget.EditText;

import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.List;

/**
 * NativeActivity with the hooks the Rust launcher needs that the stock
 * activity does not forward across JNI:
 *
 * <ul>
 *   <li>system file / folder picker results (ACTION_OPEN_DOCUMENT /
 *       ACTION_OPEN_DOCUMENT_TREE) and resolving the picked document URI to
 *       its real path on shared storage (falling back to copying the content
 *       into the app-private data directory);</li>
 *   <li>a hidden {@link EditText} that owns the system soft keyboard, so IME
 *       composition (Chinese pinyin etc.) works for the launcher's egui text
 *       fields: a NativeActivity has no editable view of its own.</li>
 * </ul>
 */
public class LauncherActivity extends NativeActivity {
    private static final int REQUEST_PICK = 0x4b54;
    private static final String EXT_STORAGE_AUTHORITY = "com.android.externalstorage.documents";

    /** Set by onActivityResult: null = canceled, otherwise the picked URI. */
    public static volatile String pickedUri = null;
    /** Incremented whenever a picker result is delivered. */
    public static volatile long pickedSeq = 0L;

    /** Contents of the hidden IME EditText (includes the active composition). */
    public static volatile String imeText = "";
    /** Incremented on every change of {@link #imeText}. */
    public static volatile long imeSeq = 0L;

    private EditText imeEdit;
    private boolean imeUpdating = false;

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        try {
            imeEdit = new EditText(this);
            imeEdit.setInputType(InputType.TYPE_CLASS_TEXT);
            imeEdit.setSingleLine(true);
            imeEdit.setBackgroundColor(0);
            imeEdit.setTextColor(0);
            imeEdit.setTextSize(TypedValue.COMPLEX_UNIT_PX, 1f);
            imeEdit.setAlpha(0.01f);
            imeEdit.setGravity(Gravity.TOP | Gravity.START);
            imeEdit.setImeOptions(EditorInfo.IME_ACTION_SEARCH
                    | EditorInfo.IME_FLAG_NO_EXTRACT_UI
                    | EditorInfo.IME_FLAG_NO_FULLSCREEN);
            imeEdit.addTextChangedListener(new TextWatcher() {
                @Override
                public void beforeTextChanged(CharSequence s, int start, int count, int after) {
                }

                @Override
                public void onTextChanged(CharSequence s, int start, int before, int count) {
                }

                @Override
                public void afterTextChanged(Editable s) {
                    if (imeUpdating) {
                        return;
                    }
                    imeText = s.toString();
                    imeSeq++;
                }
            });
            imeEdit.setOnEditorActionListener((v, actionId, event) -> {
                hideIme();
                return true;
            });
            addContentView(imeEdit, new ViewGroup.LayoutParams(1, 1));
        } catch (Throwable t) {
            imeEdit = null;
        }
    }

    // ---------- soft-keyboard bridge ----------

    /** Opens the soft keyboard with {@code text} pre-filled (called from native code). */
    public void kirilumeImeShow(final String text) {
        runOnUiThread(() -> {
            if (imeEdit == null) {
                return;
            }
            try {
                final String value = text == null ? "" : text;
                imeUpdating = true;
                imeEdit.setText(value);
                imeEdit.setSelection(imeEdit.getText().length());
                imeUpdating = false;
                imeText = value;
                imeSeq++;
                imeEdit.setVisibility(View.VISIBLE);
                imeEdit.requestFocus();
                showSoftInputNow();
                imeEdit.postDelayed(this::showSoftInputNow, 120);
            } catch (Throwable t) {
                imeUpdating = false;
            }
        });
    }

    @SuppressWarnings("deprecation")
    private void showSoftInputNow() {
        if (imeEdit == null || !imeEdit.hasFocus()) {
            return;
        }
        try {
            InputMethodManager imm =
                    (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
            if (imm == null) {
                return;
            }
            boolean shown = imm.showSoftInput(imeEdit, 0);
            if (!shown && !imm.isActive(imeEdit)) {
                imm.toggleSoftInput(InputMethodManager.SHOW_FORCED, 0);
            }
        } catch (Throwable ignored) {
        }
    }

    /** Replaces the EditText contents without touching keyboard visibility. */
    public void kirilumeImeSetText(final String text) {
        runOnUiThread(() -> {
            if (imeEdit == null) {
                return;
            }
            try {
                final String value = text == null ? "" : text;
                imeUpdating = true;
                imeEdit.setText(value);
                imeEdit.setSelection(imeEdit.getText().length());
                imeUpdating = false;
                imeText = value;
                imeSeq++;
            } catch (Throwable t) {
                imeUpdating = false;
            }
        });
    }

    /** Closes the soft keyboard (called from native code). */
    public void kirilumeImeHide() {
        runOnUiThread(this::hideIme);
    }

    private void hideIme() {
        if (imeEdit == null) {
            return;
        }
        try {
            InputMethodManager imm =
                    (InputMethodManager) getSystemService(INPUT_METHOD_SERVICE);
            if (imm != null) {
                imm.hideSoftInputFromWindow(imeEdit.getWindowToken(), 0);
            }
            imeEdit.clearFocus();
        } catch (Throwable ignored) {
        }
    }

    // ---------- system pickers ----------

    /** Opens the system document picker (called from native code on any thread). */
    public void kirilumeStartPick(String initialDir) {
        runOnUiThread(() -> {
            try {
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
                intent.addCategory(Intent.CATEGORY_OPENABLE);
                intent.setType("*/*");
                Uri init = documentUriForPath(initialDir, false);
                if (init != null) {
                    intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI, init);
                }
                startActivityForResult(intent, REQUEST_PICK);
            } catch (Exception e) {
                pickedUri = null;
                pickedSeq++;
            }
        });
    }

    /** Opens the system folder picker (ACTION_OPEN_DOCUMENT_TREE). */
    public void kirilumeStartPickTree(String initialDir) {
        runOnUiThread(() -> {
            try {
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
                Uri init = documentUriForPath(initialDir, true);
                if (init != null) {
                    intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI, init);
                }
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
     * Resolves a picked document / tree URI to its real filesystem path on
     * shared storage (e.g. {@code /storage/emulated/0/Games/foo/start.xp3}),
     * or returns null when the provider does not expose a real path.
     */
    public String kirilumePickResolve(String uriStr) {
        try {
            Uri uri = Uri.parse(uriStr);
            String path = resolveDocumentPath(uri);
            if (path == null || path.isEmpty()) {
                return null;
            }
            File f = new File(path);
            if (!f.exists()) {
                return null;
            }
            return f.getAbsolutePath();
        } catch (Throwable t) {
            return null;
        }
    }

    private String resolveDocumentPath(Uri uri) {
        if (uri == null) {
            return null;
        }
        String scheme = uri.getScheme();
        if ("file".equals(scheme)) {
            return uri.getPath();
        }
        String auth = uri.getAuthority();
        if (auth == null) {
            return null;
        }
        String docId = null;
        List<String> segs = uri.getPathSegments();
        if (segs != null) {
            for (int i = 0; i + 1 < segs.size(); i++) {
                String seg = segs.get(i);
                if ("document".equals(seg) || "tree".equals(seg)) {
                    docId = segs.get(i + 1);
                    break;
                }
            }
        }
        if (docId == null) {
            return null;
        }
        if (EXT_STORAGE_AUTHORITY.equals(auth)) {
            return externalDocIdToPath(docId);
        }
        if (docId.startsWith("raw:")) {
            String p = docId.substring(4);
            if (p.startsWith("/")) {
                return p;
            }
        }
        if ("com.android.providers.downloads.documents".equals(auth)) {
            return resolveDownloadsDoc(docId);
        }
        if ("com.android.providers.media.documents".equals(auth)) {
            return resolveMediaDoc(docId);
        }
        return null;
    }

    /** Maps an ExternalStorageProvider doc id ("primary:Games/x") to a path. */
    private String externalDocIdToPath(String docId) {
        int colon = docId.indexOf(':');
        if (colon < 0) {
            return null;
        }
        String vol = docId.substring(0, colon);
        String rel = docId.substring(colon + 1);
        while (rel.startsWith("/")) {
            rel = rel.substring(1);
        }
        String base;
        if ("primary".equalsIgnoreCase(vol)) {
            base = Environment.getExternalStorageDirectory().getAbsolutePath();
        } else if ("home".equalsIgnoreCase(vol)) {
            base = new File(Environment.getExternalStorageDirectory(),
                    Environment.DIRECTORY_DOCUMENTS).getAbsolutePath();
        } else {
            base = "/storage/" + vol;
        }
        if (rel.isEmpty()) {
            return base;
        }
        return base + "/" + rel;
    }

    private String resolveDownloadsDoc(String docId) {
        String id = docId;
        if (id.startsWith("raw:")) {
            String p = id.substring(4);
            if (p.startsWith("/")) {
                return p;
            }
        }
        if (id.startsWith("msf:") || id.startsWith("msd:")) {
            id = id.substring(4);
        }
        if (id.isEmpty()) {
            return null;
        }
        for (int i = 0; i < id.length(); i++) {
            if (!Character.isDigit(id.charAt(i))) {
                return null;
            }
        }
        try (Cursor cur = getContentResolver().query(
                Uri.parse("content://downloads/public_downloads/" + id),
                new String[]{"_data"}, null, null, null)) {
            if (cur != null && cur.moveToFirst()) {
                String p = cur.getString(0);
                if (p != null && !p.isEmpty()) {
                    return p;
                }
            }
        } catch (Throwable ignored) {
        }
        if (Build.VERSION.SDK_INT >= 29) {
            try (Cursor cur = getContentResolver().query(
                    Uri.parse("content://media/external/downloads"),
                    new String[]{"_data"},
                    "_id=?",
                    new String[]{id}, null)) {
                if (cur != null && cur.moveToFirst()) {
                    String p = cur.getString(0);
                    if (p != null && !p.isEmpty()) {
                        return p;
                    }
                }
            } catch (Throwable ignored) {
            }
        }
        return null;
    }

    private String resolveMediaDoc(String docId) {
        int colon = docId.indexOf(':');
        if (colon <= 0) {
            return null;
        }
        String kind = docId.substring(0, colon);
        String rest = docId.substring(colon + 1);
        if ("primary".equalsIgnoreCase(kind) || "external".equalsIgnoreCase(kind)) {
            return externalDocIdToPath("primary:" + rest);
        }
        Uri base;
        if ("image".equals(kind)) {
            base = MediaStore.Images.Media.EXTERNAL_CONTENT_URI;
        } else if ("video".equals(kind)) {
            base = MediaStore.Video.Media.EXTERNAL_CONTENT_URI;
        } else if ("audio".equals(kind)) {
            base = MediaStore.Audio.Media.EXTERNAL_CONTENT_URI;
        } else if ("document".equals(kind)) {
            base = MediaStore.Files.getContentUri("external");
        } else {
            return null;
        }
        try (Cursor cur = getContentResolver().query(
                base, new String[]{"_data"}, "_id=?", new String[]{rest}, null)) {
            if (cur != null && cur.moveToFirst()) {
                return cur.getString(0);
            }
        } catch (Throwable ignored) {
        }
        return null;
    }

    /**
     * Builds a DocumentsProvider URI (for EXTRA_INITIAL_URI) from a real
     * filesystem path. Returns null when the path is not on shared storage.
     */
    private Uri documentUriForPath(String rawPath, boolean tree) {
        if (rawPath == null) {
            return null;
        }
        String path = rawPath.trim();
        if (path.isEmpty()) {
            return null;
        }
        try {
            File f = new File(path);
            if (!f.isDirectory()) {
                f = f.getParentFile();
            }
            if (f == null || !f.exists() || !f.isDirectory()) {
                return null;
            }
            path = f.getAbsolutePath();
            String ext = Environment.getExternalStorageDirectory().getAbsolutePath();
            while (ext.endsWith("/")) {
                ext = ext.substring(0, ext.length() - 1);
            }
            String docId = null;
            if (path.equals(ext)) {
                docId = "primary:";
            } else if (path.startsWith(ext + "/")) {
                docId = "primary:" + path.substring(ext.length() + 1);
            } else if (path.startsWith("/storage/")) {
                String rest = path.substring("/storage/".length());
                int slash = rest.indexOf('/');
                if (slash > 0) {
                    docId = rest.substring(0, slash) + ":" + rest.substring(slash + 1);
                } else if (!rest.isEmpty()) {
                    docId = rest + ":";
                }
            }
            if (docId == null) {
                return null;
            }
            return tree
                    ? DocumentsContract.buildTreeDocumentUri(EXT_STORAGE_AUTHORITY, docId)
                    : DocumentsContract.buildDocumentUri(EXT_STORAGE_AUTHORITY, docId);
        } catch (Throwable t) {
            return null;
        }
    }

    /**
     * Copies the picked content URI to {@code destDir/<stem>/<name>} and
     * returns the local file path, or null on failure. Only used as a
     * fallback when the provider hides the real path.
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
