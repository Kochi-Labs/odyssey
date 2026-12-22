/* Keep the archive decoders on separate executable pages. The loader
   then faults them in when the user actually opens an archive. */
SECTIONS {
  .archive_text ALIGN(4096) : {
    *(.text.*7archive* .text.*sevenz_rust2* .text.*rars* .text.*lzma_rust2* .text.*ruzstd* .text.*3zip* .text.*3tar*)
  }
} INSERT BEFORE .text;
