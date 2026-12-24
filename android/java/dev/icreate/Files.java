package dev.icreate;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.net.Uri;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;

/** Copies between the app's own files, which the engine can read, and everything else. */
final class Files {
    static final String ARTWORK = ".icreate";
    private static final long MOST = 2L << 30;

    private Files() {}

    static File in(Context context) {
        return new File(context.getCacheDir(), "in");
    }

    /** Left over from last time. */
    static void tidy(Context context) {
        delete(in(context));
        delete(new File(context.getCacheDir(), "out"));
    }

    private static void delete(File file) {
        File[] inside = file.listFiles();
        if (inside != null) {
            for (File other : inside) {
                delete(other);
            }
        }
        file.delete();
    }

    /** Into a folder of its own, as names may be the same. Artworks go to the gallery. */
    static File fetch(Context context, Uri uri) throws IOException {
        String name = name(context.getContentResolver(), uri);
        boolean artwork = name.toLowerCase().endsWith(ARTWORK);
        File folder = artwork
                ? new File(context.getFilesDir(), "gallery")
                : new File(in(context), Long.toString(System.nanoTime()));
        if (!folder.isDirectory() && !folder.mkdirs()) {
            throw new IOException("There is no room for it");
        }
        File file = new File(folder, name);
        if (artwork) {
            String stem = name.substring(0, name.length() - ARTWORK.length());
            for (int i = 2; file.exists(); i++) {
                file = new File(folder, stem + " " + i + ARTWORK);
            }
        }
        // Half a file never gets the final name.
        File part = new File(folder, "." + System.nanoTime() + ".part");
        try (InputStream from = context.getContentResolver().openInputStream(uri);
                OutputStream to = new FileOutputStream(part)) {
            if (from == null) {
                throw new IOException("It cannot be opened");
            }
            copy(from, to);
        } catch (IOException | RuntimeException e) {
            part.delete();
            throw e;
        }
        if (!part.renameTo(file)) {
            part.delete();
            throw new IOException("It cannot be saved");
        }
        return file;
    }

    static void deliver(Context context, File file, Uri uri) throws IOException {
        try (InputStream from = new FileInputStream(file);
                OutputStream to = context.getContentResolver().openOutputStream(uri, "wt")) {
            if (to == null) {
                throw new IOException("It cannot be written");
            }
            copy(from, to);
        }
    }

    private static void copy(InputStream from, OutputStream to) throws IOException {
        byte[] buffer = new byte[1 << 16];
        long total = 0;
        for (int count; (count = from.read(buffer)) > 0; ) {
            total += count;
            if (total > MOST) {
                throw new IOException("It is too large");
            }
            to.write(buffer, 0, count);
        }
        to.flush();
    }

    /** Never leads out of the folder it is put in, whatever another app says. */
    private static String name(ContentResolver resolver, Uri uri) {
        String name = null;
        String[] columns = {OpenableColumns.DISPLAY_NAME};
        try (Cursor cursor = resolver.query(uri, columns, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                name = cursor.getString(0);
            }
        } catch (RuntimeException e) {
            // Then it has none.
        }
        if (name == null) {
            name = uri.getLastPathSegment();
        }
        name = name == null ? "" : name.replaceAll("[\\\\/:*?\"<>|\\p{Cntrl}]", " ").trim();
        name = name.replaceFirst("^\\.+", "");
        if (name.length() > 80) {
            name = name.substring(name.length() - 80);
        }
        return name.isEmpty() ? "Picture" : name;
    }
}
