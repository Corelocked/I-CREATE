package dev.icreate;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.List;

/** Hands the last picture that was copied, and the last that was shared, to other apps. */
public final class PictureProvider extends ContentProvider {
    /** The folders, with one picture each. They stay when the app ends, unlike what is in "out". */
    static final String CLIPBOARD = "clipboard", SHARED = "shared";
    private static final String AUTHORITY = "dev.icreate.pictures";

    /** Take a finished PNG file, in place of the one before. */
    static Uri keep(Context context, File file, String folder) throws IOException {
        File place = new File(root(context), folder);
        File[] before = place.listFiles();
        if (before != null) {
            for (File old : before) {
                Files.delete(old);
            }
        }
        // A new address each time, as others may remember what was at the last one.
        String number = Long.toString(System.currentTimeMillis());
        File own = new File(place, number);
        File kept = new File(own, file.getName());
        if (!own.mkdirs() || !file.renameTo(kept)) {
            throw new IOException("There is no room for it");
        }
        return new Uri.Builder().scheme("content").authority(AUTHORITY)
                .appendPath(folder).appendPath(number).appendPath(kept.getName()).build();
    }

    private static File root(Context context) {
        return new File(context.getCacheDir(), "pictures");
    }

    /** Only finds what is really there, so that no address leads anywhere else. */
    private File find(Uri uri) {
        List<String> path = uri.getPathSegments();
        Context context = getContext();
        if (context == null || path.size() != 3
                || !(path.get(0).equals(CLIPBOARD) || path.get(0).equals(SHARED))) {
            return null;
        }
        File place = root(context);
        for (String name : path) {
            File found = null;
            File[] inside = place.listFiles();
            if (inside != null) {
                for (File file : inside) {
                    if (file.getName().equals(name)) {
                        found = file;
                    }
                }
            }
            if (found == null) {
                return null;
            }
            place = found;
        }
        return place.isFile() ? place : null;
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        File file = find(uri);
        if (file == null || !"r".equals(mode)) {
            throw new FileNotFoundException("There is no such picture");
        }
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public String getType(Uri uri) {
        return find(uri) == null ? null : "image/png";
    }

    @Override
    public Cursor query(Uri uri, String[] columns, String where, String[] values, String order) {
        String[] known = {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        MatrixCursor cursor = new MatrixCursor(columns == null ? known : columns, 1);
        File file = find(uri);
        if (file != null) {
            MatrixCursor.RowBuilder row = cursor.newRow();
            for (String column : cursor.getColumnNames()) {
                row.add(OpenableColumns.DISPLAY_NAME.equals(column) ? file.getName()
                        : OpenableColumns.SIZE.equals(column) ? (Object) file.length() : null);
            }
        }
        return cursor;
    }

    // Nothing here can be changed from outside.

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String where, String[] arguments) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String where, String[] arguments) {
        throw new UnsupportedOperationException();
    }
}
