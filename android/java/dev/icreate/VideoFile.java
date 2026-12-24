package dev.icreate;

import android.media.Image;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.media.MediaMuxer;
import java.io.IOException;
import java.nio.ByteBuffer;

/** Makes an MP4 file. Used from Rust, on one thread. */
final class VideoFile {
    private static final long PATIENCE = 10_000;
    /** Microseconds until a silent encoder counts as broken. */
    private static final long TOO_LONG = 10_000_000;

    private final int width, height, rate;
    private final MediaCodec codec;
    private final MediaMuxer muxer;
    private final MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
    private int track = -1;
    private long pictures;

    VideoFile(String path, int width, int height, int rate, int bits) throws IOException {
        this.width = width;
        this.height = height;
        this.rate = rate;
        String type = MediaFormat.MIMETYPE_VIDEO_AVC;
        MediaFormat format = MediaFormat.createVideoFormat(type, width, height);
        format.setInteger(MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible);
        format.setInteger(MediaFormat.KEY_BIT_RATE, bits);
        format.setInteger(MediaFormat.KEY_FRAME_RATE, rate);
        format.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2);
        format.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709);
        format.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_LIMITED);
        format.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO);
        codec = MediaCodec.createEncoderByType(type);
        MediaMuxer opened = null;
        try {
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            opened = new MediaMuxer(path, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4);
            codec.start();
        } catch (IOException | RuntimeException e) {
            codec.release();
            if (opened != null) {
                opened.release();
            }
            throw e;
        }
        muxer = opened;
    }

    /** NV12 without gaps, in a direct buffer. */
    void picture(ByteBuffer nv12) throws IOException {
        int index = input();
        Image image = codec.getInputImage(index);
        if (image == null) {
            throw new IOException("the encoder takes no pictures");
        }
        Image.Plane[] planes = image.getPlanes();
        copy(nv12, 0, 1, width, height, planes[0]);
        copy(nv12, width * height, 2, width / 2, height / 2, planes[1]);
        copy(nv12, width * height + 1, 2, width / 2, height / 2, planes[2]);
        codec.queueInputBuffer(index, 0, width * height * 3 / 2, time(), 0);
        pictures++;
        write(false);
    }

    /** Phones differ in how they arrange the colours. */
    private void copy(ByteBuffer from, int start, int step, int columns, int rows, Image.Plane to) {
        ByteBuffer out = to.getBuffer();
        int first = out.position();
        byte[] line = new byte[columns * step];
        byte[] kept = new byte[(columns - 1) * to.getPixelStride() + 1];
        for (int y = 0; y < rows; y++) {
            int length = Math.min(line.length, from.limit() - (start + y * width));
            from.position(start + y * width);
            from.get(line, 0, length);
            out.position(first + y * to.getRowStride());
            if (step == 1 && to.getPixelStride() == 1) {
                out.put(line, 0, columns);
                continue;
            }
            // The other colour may be in between.
            out.get(kept);
            for (int x = 0; x < columns; x++) {
                kept[x * to.getPixelStride()] = line[x * step];
            }
            out.position(first + y * to.getRowStride());
            out.put(kept);
        }
    }

    private long time() {
        return pictures * 1_000_000 / rate;
    }

    private int input() throws IOException {
        for (long waited = 0; waited < TOO_LONG; waited += PATIENCE) {
            int index = codec.dequeueInputBuffer(PATIENCE);
            if (index >= 0) {
                return index;
            }
            write(false);
        }
        throw new IOException("the encoder does not answer");
    }

    /** What is finished so far, or with {@code all} everything. */
    private void write(boolean all) throws IOException {
        long waited = 0;
        while (true) {
            int index = codec.dequeueOutputBuffer(info, all ? PATIENCE : 0);
            if (index == MediaCodec.INFO_TRY_AGAIN_LATER) {
                if (!all) {
                    return;
                }
                waited += PATIENCE;
                if (waited > TOO_LONG) {
                    throw new IOException("the encoder does not finish");
                }
            } else if (index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                track = muxer.addTrack(codec.getOutputFormat());
                muxer.start();
            } else if (index >= 0) {
                waited = 0;
                ByteBuffer data = codec.getOutputBuffer(index);
                boolean setup = (info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0;
                if (data != null && info.size > 0 && !setup) {
                    muxer.writeSampleData(track, data, info);
                }
                codec.releaseOutputBuffer(index, false);
                if ((info.flags & MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                    return;
                }
            }
        }
    }

    void finish() throws IOException {
        codec.queueInputBuffer(input(), 0, 0, time(), MediaCodec.BUFFER_FLAG_END_OF_STREAM);
        write(true);
        muxer.stop();
    }

    /** Always the last call, whether it is finished or not. */
    void close() {
        codec.release();
        try {
            muxer.release();
        } catch (IllegalStateException e) {
            // It was not finished, and nobody wants the file.
        }
    }
}
