package dev.icreate;

import android.content.ContentResolver;
import android.content.Context;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.ColorSpace;
import android.graphics.ImageDecoder;
import android.net.Uri;
import android.provider.OpenableColumns;
import java.io.BufferedOutputStream;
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
    /** As many as the engine keeps of a picture. */
    private static final double MOST_PIXELS = 4096 * 4096;

    private Files() {}

    static File in(Context context) {
        return new File(context.getCacheDir(), "in");
    }

    /** Left over from last time. */
    static void tidy(Context context) {
        delete(in(context));
        delete(new File(context.getCacheDir(), "out"));
    }

    static void delete(File file) {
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
        return fetch(context, uri, new File(in(context), Long.toString(System.nanoTime())));
    }

    /** One that the engine can read, whatever kind it was. */
    static File fetchPicture(Context context, Uri uri) throws IOException {
        File folder = new File(in(context), "picture");
        // The one before is on its canvas by now. They are large.
        delete(folder);
        File file = fetch(context, uri, folder);
        if (file.getName().endsWith(ARTWORK) || isPlain(file)) {
            return file;
        }
        try {
            return convert(file);
        } finally {
            file.delete();
        }
    }

    /** Whether it is a PNG, JPEG or Photoshop file, which the engine reads by itself. */
    private static boolean isPlain(File file) throws IOException {
        byte[] start = new byte[4];
        try (InputStream from = new FileInputStream(file)) {
            int count = from.read(start);
            boolean png = start[0] == (byte) 0x89 && start[1] == 'P' && start[2] == 'N';
            boolean jpeg = start[0] == (byte) 0xff && start[1] == (byte) 0xd8;
            boolean photoshop = start[0] == '8' && start[1] == 'B' && start[2] == 'P'
                    && start[3] == 'S';
            return count == start.length && (png || jpeg || photoshop);
        }
    }

    /** The way up it was taken, as Android takes care of that. */
    private static File convert(File file) throws IOException {
        Bitmap picture;
        try {
            picture = ImageDecoder.decodeBitmap(ImageDecoder.createSource(file),
                    (decoder, info, source) -> {
                        double pixels = (double) info.getSize().getWidth()
                                * info.getSize().getHeight();
                        double scale = Math.min(1, Math.sqrt(MOST_PIXELS / pixels));
                        if (scale < 1) {
                            decoder.setTargetSize(
                                    Math.max(1, (int) (info.getSize().getWidth() * scale)),
                                    Math.max(1, (int) (info.getSize().getHeight() * scale)));
                        }
                        decoder.setAllocator(ImageDecoder.ALLOCATOR_SOFTWARE);
                        decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB));
                    });
        } catch (OutOfMemoryError e) {
            throw new IOException("The picture is too large", e);
        } catch (IOException | RuntimeException e) {
            throw new IOException("Android cannot read this kind of picture", e);
        }
        String name = file.getName();
        int end = name.lastIndexOf('.');
        // Not the name of the file it is made from.
        File result = new File(new File(file.getParentFile(), "png"),
                (end > 0 ? name.substring(0, end) : name) + ".png");
        result.getParentFile().mkdirs();
        try (OutputStream to = new BufferedOutputStream(new FileOutputStream(result))) {
            if (!picture.compress(Bitmap.CompressFormat.PNG, 100, to)) {
                throw new IOException("There is no room for it");
            }
        } finally {
            picture.recycle();
        }
        return result;
    }

    private static File fetch(Context context, Uri uri, File own) throws IOException {
        String name = name(context.getContentResolver(), uri);
        boolean artwork = name.toLowerCase().endsWith(ARTWORK);
        File folder = artwork ? new File(context.getFilesDir(), "gallery") : own;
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
