use anyhow::{Context, Result, ensure};
use clap::Parser;
use goblin::elf32::{
    header::Header,
    program_header::{PF_R, PF_X, PT_LOAD, ProgramHeader},
    reloc::{R_MIPS_GPREL16, R_MIPS_PC16, Rel, SIZEOF_REL},
    section_header::{SHF_ALLOC, SHT_LOPROC, SHT_REL, SHT_SYMTAB, SectionHeader},
    sym::{SIZEOF_SYM, Sym},
};
use scroll::{
    Endian,
    ctx::{TryFromCtx, TryIntoCtx},
};
use std::{collections::HashMap, ffi::CStr, fs, path::PathBuf};

const ELF_EXEC_TYPE: u16 = 0x0002;
const ELF_MACHINE_MIPS: u16 = 0x0008;

const PRX_EXEC_TYPE: u16 = 0xFFA0;
const PRX_SHT_REL: u32 = SHT_LOPROC | 0xA0;
const PRX_SEGMENT_ALIGN: u32 = 0x10;

#[derive(Parser, Debug)]
#[command(
    name = "prxgen",
    author = "Marko Mijalkovic <marko.mijalkovic97@gmail.com>, Josh Wood <sk83rjosh@gmail.com>",
    version = "0.1",
    about = "Convert PSP ELF files to PRX format"
)]
struct Args {
    #[arg(name = "in_file.elf", help = "Input ELF file")]
    in_file: PathBuf,
    #[arg(name = "out_file.prx", help = "Output PRX file")]
    out_file: PathBuf,
    #[arg(
        default_value = ".rodata.sceModuleInfo",
        help = "Alternative name for .rodata.sceModuleInfo section"
    )]
    minfo: String,
}

fn align_up(value: usize, align: usize) -> usize {
    let align = align.max(1);
    value.div_ceil(align) * align
}

fn main() -> Result<()> {
    let args = Args::parse();
    PrxBuilder::new(args.in_file, &args.minfo)?
        .modify()?
        .save(args.out_file)
}

struct PrxBuilder<'a> {
    mod_info_sh_name: &'a str,
    elf_bytes: Vec<u8>,
    header: Header,
    section_headers: Vec<SectionHeader>,
    program_headers: Vec<ProgramHeader>,
    relocations: HashMap<usize, Vec<Rel>>,
}

impl<'a> PrxBuilder<'a> {
    /// Load the input ELF file and parse important structures.
    fn new(path: PathBuf, mod_info_sh_name: &'a str) -> Result<Self> {
        let elf_bytes =
            fs::read(&path).with_context(|| format!("failed to read {}", path.display()))?;
        let header = Header::parse(&elf_bytes).context("failed to parse ELF header")?;

        // Validate ELF header.
        ensure!(
            header.e_type == ELF_EXEC_TYPE,
            "expected ELF type {:#06x}, got {:#06x}",
            ELF_EXEC_TYPE,
            header.e_type
        );
        ensure!(
            header.e_machine == ELF_MACHINE_MIPS,
            "expected MIPS machine ({:#06x}), got {:#06x}",
            ELF_MACHINE_MIPS,
            header.e_machine
        );
        ensure!(
            header.e_shstrndx < header.e_shnum,
            "e_shstrndx ({}) >= e_shnum ({})",
            header.e_shstrndx,
            header.e_shnum
        );

        let section_headers = SectionHeader::from_bytes(
            &elf_bytes[header.e_shoff as usize..],
            header.e_shnum as usize,
        );
        let program_headers = ProgramHeader::from_bytes(
            &elf_bytes[header.e_phoff as usize..],
            header.e_phnum as usize,
        );

        let relocations: HashMap<usize, Vec<Rel>> = section_headers
            .iter()
            .enumerate()
            .filter(|(_, sh)| {
                if sh.sh_type == SHT_REL || sh.sh_type == PRX_SHT_REL {
                    let sh_target = section_headers[sh.sh_info as usize];
                    sh_target.sh_flags & SHF_ALLOC != 0
                } else {
                    false
                }
            })
            .map(|(i, sh)| {
                let start_idx = sh.sh_offset as usize;
                let end_idx = sh.sh_size as usize + start_idx;
                let relocs = elf_bytes[start_idx..end_idx]
                    .chunks(SIZEOF_REL)
                    .map(|rel_bytes| {
                        Rel::try_from_ctx(rel_bytes, Endian::Little)
                            .map(|(r, _)| r)
                            .context("failed to parse relocation")
                    })
                    .collect::<Result<Vec<_>>>()?;

                Ok((i, relocs))
            })
            .collect::<Result<_>>()?;

        ensure!(!relocations.is_empty(), "ELF has no relocations");

        Ok(Self {
            mod_info_sh_name,
            elf_bytes,
            header,
            section_headers,
            program_headers,
            relocations,
        })
    }

    /// Modify the inner structures to create a PRX format file.
    fn modify(mut self) -> Result<Self> {
        // Change ELF type, and program header count.
        self.header.e_type = PRX_EXEC_TYPE;
        self.header.e_phnum = 1;

        // Change all relocation types.
        for (i, rels) in &mut self.relocations {
            let relocation_header = &self.section_headers[*i];

            // Don't touch relocations with invalid links.
            let Some(symbols_header) =
                &self.section_headers.get(relocation_header.sh_link as usize)
            else {
                continue;
            };

            // Don't touch relocations without symbols.
            if symbols_header.sh_type != SHT_SYMTAB {
                continue;
            }

            // Load symbols.
            let symbols = {
                let start_idx = symbols_header.sh_offset as usize;
                let end_idx = symbols_header.sh_size as usize + start_idx;
                self.elf_bytes[start_idx..end_idx]
                    .chunks(SIZEOF_SYM)
                    .map(|rel_bytes| {
                        Sym::try_from_ctx(rel_bytes, Endian::Little)
                            .map(|(s, _)| s)
                            .context("failed to parse symbol")
                    })
                    .collect::<Result<Vec<Sym>>>()?
            };

            // Remove weak relocations.
            rels.retain(|rel| {
                // 16-bit relocs are unsupported.
                if matches!(rel.r_info & 0xFF, R_MIPS_GPREL16 | R_MIPS_PC16) {
                    false
                // relocs outside of section zero must be removed.
                } else if let Some(symbol) = symbols.get((rel.r_info >> 8) as usize) {
                    symbol.st_shndx != 0
                // relocs with invalid symbols must be removed.
                } else {
                    false
                }
            });

            // Set upper 24 bits to 0 (OFS_BASE, ADDR_BASE).
            for rel in rels {
                rel.r_info &= 0xff;
            }
        }

        // Update all relocation headers.
        for (i, rels) in &mut self.relocations {
            let section_header = &mut self.section_headers[*i];
            section_header.sh_type = PRX_SHT_REL;
            section_header.sh_size = (rels.len() * SIZEOF_REL) as u32;
        }

        // Remove leftover SHT_REL sections that target non-ALLOC sections.
        // These were not collected into self.relocations (filtered out above)
        // but their section headers remain. The PSP kernel processes ALL
        // relocation sections it finds, so leftover SHT_REL sections cause
        // it to apply bogus relocations, corrupting module state and
        // preventing sceKernelStartModule from working.
        for (i, sh) in self.section_headers.iter_mut().enumerate() {
            if sh.sh_type == SHT_REL && !self.relocations.contains_key(&i) {
                // Zero out the section header so the kernel ignores it.
                sh.sh_type = 0; // SHT_NULL
                sh.sh_size = 0;
            }
        }

        // Get module info
        let module_info = {
            let sh_string_table = self.section_headers[self.header.e_shstrndx as usize];
            let start_idx = sh_string_table.sh_offset as usize;
            let end_idx = start_idx + sh_string_table.sh_size as usize;
            let section_names = &self.elf_bytes[start_idx..end_idx];
            let section_name = self.mod_info_sh_name;

            self.section_headers.iter().find(|sh| {
                CStr::from_bytes_until_nul(&section_names[sh.sh_name as usize..])
                    .is_ok_and(|n| n.to_str().is_ok_and(|n| n == section_name))
            })
        };

        let module_info = module_info.context("failed to find module info section")?;

        let module_info_flags = module_info.sh_flags;
        let module_info_addr = module_info.sh_addr;

        {
            // Merge all `LOAD` segments, as the PSP seems to only be able to handle one.
            // The input ELF's segments can have different file-offset/vaddr biases
            // when a segment requires more than the default 16-byte alignment (the
            // linker inserts padding in the file). Lay out the merged segment by
            // virtual address so one PT_LOAD maps every byte correctly, and keep
            // p_offset congruent with p_vaddr for the resulting p_align.
            let load_segments: Vec<_> = self
                .program_headers
                .iter()
                .filter(|ph| ph.p_type == PT_LOAD)
                .copied()
                .collect();

            let first_load = load_segments
                .first()
                .context("program had no LOAD segments")?;
            ensure!(
                first_load.p_vaddr == 0,
                "first LOAD segment vaddr is {:#x}, expected 0",
                first_load.p_vaddr
            );

            let mut align = PRX_SEGMENT_ALIGN;
            let mut mem_size = 0;
            let mut file_size = 0;
            for ph in &load_segments {
                align = align.max(ph.p_align);
                mem_size = mem_size.max(ph.p_vaddr + ph.p_memsz);
                file_size = file_size.max(ph.p_vaddr + ph.p_filesz);
            }
            let segment_offset = align_up(first_load.p_offset as usize, align as usize) as u32;

            self.relayout(segment_offset, file_size, &load_segments)?;

            let module_info_offset = segment_offset + module_info_addr;
            let program_header = &mut self.program_headers[0];
            program_header.p_type = PT_LOAD;
            program_header.p_offset = segment_offset;
            program_header.p_vaddr = 0;
            program_header.p_paddr = {
                // Check if we are a kernel module.
                if module_info_flags & 0x100 != 0 {
                    0x80000000 | module_info_offset
                } else {
                    module_info_offset
                }
            };
            program_header.p_filesz = file_size;
            program_header.p_memsz = mem_size;
            program_header.p_flags = PF_R | PF_X;
            program_header.p_align = align;
        }

        Ok(self)
    }

    /// Rebuild the file with one linearly mapped allocated segment while
    /// preserving the non-allocated tail and updating section file offsets.
    fn relayout(
        &mut self,
        segment_offset: u32,
        file_size: u32,
        load_segments: &[ProgramHeader],
    ) -> Result<()> {
        let old_bytes = std::mem::take(&mut self.elf_bytes);
        let first_offset = load_segments[0].p_offset;
        let mut out = vec![0u8; segment_offset as usize];
        out[..first_offset as usize].copy_from_slice(&old_bytes[..first_offset as usize]);

        let new_end = segment_offset + file_size;
        out.resize(new_end as usize, 0);
        let mut old_end = 0;
        for ph in load_segments {
            let src_start = ph.p_offset as usize;
            let src_end = src_start + ph.p_filesz as usize;
            ensure!(src_end <= old_bytes.len(), "LOAD segment exceeds ELF size");
            old_end = old_end.max(ph.p_offset + ph.p_filesz);
            let dst_start = (segment_offset + ph.p_vaddr) as usize;
            let dst_end = dst_start + ph.p_filesz as usize;
            out[dst_start..dst_end].copy_from_slice(&old_bytes[src_start..src_end]);
        }

        // Keep the non-allocated section data and section header table after
        // the merged segment, shifting them by a constant if its end moved.
        let tail_align = self
            .section_headers
            .iter()
            .filter(|sh| sh.sh_flags & SHF_ALLOC == 0)
            .map(|sh| sh.sh_addralign)
            .max()
            .unwrap_or(1)
            .max(4);
        let tail_padding =
            (old_end as isize - new_end as isize).rem_euclid(tail_align as isize) as u32;
        let new_tail_start = new_end + tail_padding;
        let delta = new_tail_start as isize - old_end as isize;
        out.resize(new_tail_start as usize, 0);
        out.extend_from_slice(&old_bytes[old_end as usize..]);

        for sh in &mut self.section_headers {
            if sh.sh_flags & SHF_ALLOC != 0 {
                sh.sh_offset = segment_offset + sh.sh_addr;
            } else if sh.sh_offset >= old_end {
                sh.sh_offset = (sh.sh_offset as isize + delta) as u32;
            }
        }
        self.header.e_shoff = (self.header.e_shoff as isize + delta) as u32;
        self.elf_bytes = out;
        Ok(())
    }

    /// Write out the changes to a file.
    fn save(self, output: PathBuf) -> Result<()> {
        let mut bytes = self.elf_bytes;

        // Write header to buffer.
        self.header
            .try_into_ctx(&mut bytes, Endian::Little)
            .context("failed to write header")?;

        // Write updated relocations to buffer.
        for (i, rels) in self.relocations {
            let offset = self.section_headers[i].sh_offset as usize;
            for (j, rel) in rels.into_iter().enumerate() {
                let offset = offset + j * SIZEOF_REL;
                rel.try_into_ctx(&mut bytes[offset..], Endian::Little)
                    .context("failed to write relocation")?;
            }
        }

        // Write section headers to buffer.
        for (i, section_header) in self.section_headers.into_iter().enumerate() {
            let offset = self.header.e_shoff as usize + i * self.header.e_shentsize as usize;
            section_header
                .try_into_ctx(&mut bytes[offset..], Endian::Little)
                .context("failed to write section header")?;
        }

        // Write program headers to buffer.
        for (i, program_header) in self.program_headers.into_iter().enumerate() {
            let offset = self.header.e_phoff as usize + i * self.header.e_phentsize as usize;
            program_header
                .try_into_ctx(&mut bytes[offset..], Endian::Little)
                .context("failed to write program headers")?;
        }

        fs::write(&output, bytes)
            .with_context(|| format!("failed to write {}", output.display()))?;

        Ok(())
    }
}
