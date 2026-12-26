package com.ertu;

import android.content.Context;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.ImageDecoder;
import android.media.MediaMetadataRetriever;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HashSet;
import java.util.List;
import java.util.Locale;
import java.util.Set;

public class Thumb {
    static final Set<String> PHOTOS = new HashSet<>(Arrays.asList(
        "jpg", "jpeg", "png", "gif", "webp", "heic", "heif", "bmp", "tif", "tiff", "avif", "dng"
    ));
    static final Set<String> VIDEOS = new HashSet<>(Arrays.asList(
        "mp4", "m4v", "mov", "mkv", "avi", "webm", "3gp", "3g2", "mts", "m2ts", "wmv", "flv", "mpg",
        "mpeg", "ts", "vob", "ogv"
    ));
    static Context sContext;

    static String extension(String name) {
        int dot = name.lastIndexOf('.');
        if (dot <= 0) return "";
        return name.substring(dot + 1).toLowerCase(Locale.ROOT);
    }

    static Bitmap scale(Bitmap src, int max) {
        int w = src.getWidth();
        int h = src.getHeight();
        float s = Math.min(1f, (float) max / Math.max(w, h));
        int nw = Math.max(1, Math.round(w * s));
        int nh = Math.max(1, Math.round(h * s));
        return Bitmap.createScaledBitmap(src, nw, nh, true);
    }

    static Bitmap loadImage(File file, int max) throws Exception {
        try {
            ImageDecoder.Source source = ImageDecoder.createSource(file);
            Bitmap bmp = ImageDecoder.decodeBitmap(source, (decoder, info, src) -> {
                decoder.setAllocator(ImageDecoder.ALLOCATOR_SOFTWARE);
                int sw = info.getSize().getWidth();
                int sh = info.getSize().getHeight();
                int sample = 1;
                while (Math.max(sw, sh) / (sample * 2) >= max) sample *= 2;
                decoder.setTargetSampleSize(sample);
            });
            return bmp;
        } catch (Throwable t) {
            BitmapFactory.Options opts = new BitmapFactory.Options();
            opts.inSampleSize = 4;
            return BitmapFactory.decodeFile(file.getPath(), opts);
        }
    }

    static Context systemContext() {
        try {
            try { android.os.Looper.prepare(); } catch (Throwable ignored) {}
            Class<?> at = Class.forName("android.app.ActivityThread");
            Method m = at.getDeclaredMethod("systemMain");
            Object thread = m.invoke(null);
            Method get = at.getMethod("getSystemContext");
            return (Context) get.invoke(thread);
        } catch (Throwable t) {
            return null;
        }
    }

    static Bitmap loadVideo(File file, int max) throws Exception {
        if (sContext == null) sContext = systemContext();
        MediaMetadataRetriever r = new MediaMetadataRetriever();
        try (FileInputStream in = new FileInputStream(file)) {
            r.setDataSource(in.getFD());
            Bitmap frame = r.getFrameAtTime(0, MediaMetadataRetriever.OPTION_CLOSEST_SYNC);
            if (frame == null) frame = r.getFrameAtTime();
            return frame == null ? null : scale(frame, max);
        } finally {
            try { r.release(); } catch (Throwable ignored) {}
        }
    }

    static void send(String name, byte[] data) throws Exception {
        byte[] nameBytes = name.getBytes(StandardCharsets.UTF_8);
        byte[] header = ("T " + nameBytes.length + " " + data.length + "\n").getBytes(StandardCharsets.US_ASCII);
        System.out.write(header);
        System.out.write(nameBytes);
        System.out.write(data);
        System.out.flush();
    }

    public static void main(String[] args) throws Exception {
        if (args.length < 2) return;
        int max = Integer.parseInt(args[0]);
        File dir = new File(args[1]);
        File[] files = dir.listFiles();
        if (files == null) return;
        int shard = args.length > 2 ? Integer.parseInt(args[2]) : 0;
        int shards = args.length > 3 ? Integer.parseInt(args[3]) : 1;
        List<File> media = new ArrayList<>();
        for (File file : files) {
            if (!file.isFile()) continue;
            String ext = extension(file.getName());
            if (PHOTOS.contains(ext) || VIDEOS.contains(ext)) media.add(file);
        }
        media.sort(Comparator.comparing(f -> f.getName().toLowerCase(Locale.ROOT)));
        int index = 0;
        for (File file : media) {
            if ((index++ % shards) != shard) continue;
            Bitmap bmp = null;
            byte[] jpeg = new byte[0];
            try {
                String ext = extension(file.getName());
                if (VIDEOS.contains(ext)) {
                    bmp = loadVideo(file, max);
                } else {
                    bmp = loadImage(file, max);
                }
                if (bmp != null) {
                    if (Math.max(bmp.getWidth(), bmp.getHeight()) > max) bmp = scale(bmp, max);
                    ByteArrayOutputStream out = new ByteArrayOutputStream();
                    bmp.compress(Bitmap.CompressFormat.JPEG, 82, out);
                    jpeg = out.toByteArray();
                }
            } catch (Throwable t) {
                jpeg = new byte[0];
            } finally {
                if (bmp != null) bmp.recycle();
            }
            try {
                send(file.getName(), jpeg);
            } catch (Throwable t) {
                break;
            }
        }
    }
}
