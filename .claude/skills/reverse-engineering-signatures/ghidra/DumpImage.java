// Ghidra Java post-script: write every initialized memory block to one flat file in
// IMAGE layout (file offset == RVA), so the OLD exe's bytes survive outside the DB
// once Steam has patched the exe in place. Works on the lean DB.
//
// Args: <output path>
// Filter with: grep 'DumpImage.java>'
//
// @category GBFR
import ghidra.app.script.GhidraScript;
import ghidra.program.model.mem.MemoryBlock;
import java.io.RandomAccessFile;

public class DumpImage extends GhidraScript {
    @Override
    public void run() throws Exception {
        long base = currentProgram.getImageBase().getOffset();
        String out = getScriptArgs()[0];
        try (RandomAccessFile f = new RandomAccessFile(out, "rw")) {
            f.setLength(0);
            byte[] buf = new byte[1 << 20];
            for (MemoryBlock b : currentProgram.getMemory().getBlocks()) {
                long rva = b.getStart().getOffset() - base;
                println(String.format("block %s rva=0x%x size=0x%x init=%b", b.getName(), rva, b.getSize(), b.isInitialized()));
                if (!b.isInitialized() || rva < 0) continue;
                long done = 0;
                while (done < b.getSize()) {
                    int n = (int) Math.min(buf.length, b.getSize() - done);
                    b.getBytes(b.getStart().add(done), buf, 0, n);
                    f.seek(rva + done);
                    f.write(buf, 0, n);
                    done += n;
                }
            }
        }
        println("wrote " + out);
    }
}
