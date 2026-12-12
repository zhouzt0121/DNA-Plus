package com.dnaplus.core

enum class Category(val title: String) {
    Unpack("解包"),
    Pack("打包"),
    Utility("工具"),
}

/**
 * One `dna` subcommand. [template] is the default argument line; `{in}` is replaced with the
 * picked input file(s) (space separated), `{out}` with the output directory.
 */
data class Tool(
    val id: String,
    val title: String,
    val summary: String,
    val category: Category,
    val template: String,
    val inputDir: Boolean = false,
)

object Tools {
    val all = listOf(
        Tool("payload", "Payload 提取", "从 payload.bin 或卡刷包提取分区镜像", Category.Unpack, "-o {out} {in}"),
        Tool("extract", "镜像解包", "解包 ext4 / erofs / f2fs / boot / sparse 镜像", Category.Unpack, "-i {in} -o {out}"),
        Tool("lpunpack", "Super 解包", "拆分 super.img 为各动态分区", Category.Unpack, "{in} {out}"),
        Tool("sdat2img", "Dat 转 Img", "system.new.dat(.br) + transfer.list 转 img", Category.Unpack, "{in} {out}/system.img"),
        Tool("simg2img", "Sparse 转 Raw", "把 sparse 镜像转为 raw 镜像", Category.Unpack, "{in} {out}/raw.img"),

        Tool("mkerofs", "打包 EROFS", "把目录打包为 erofs 镜像", Category.Pack, "-z lz4hc {out}/system.img {in}", inputDir = true),
        Tool("mke2fs", "打包 EXT4", "把目录打包为 ext4 镜像", Category.Pack, "{in} {out}/system.img", inputDir = true),
        Tool("lpmake", "打包 Super", "把分区镜像合成 super.img", Category.Pack, "--help"),
        Tool("repack_boot", "Boot 重打包", "按原 boot 结构重新打包", Category.Pack, "-i {in} -o {out}/new-boot.img"),
        Tool("payloadpack", "打包 Payload", "把分区镜像打包为 payload.bin", Category.Pack, "-o {out}/payload.bin {in}"),
        Tool("dat_br", "Img 转 Dat.br", "把 img 转为 new.dat.br 卡刷格式", Category.Pack, "{in} {out}"),
        Tool("img2simg", "Raw 转 Sparse", "把 raw 镜像转为 sparse 镜像", Category.Pack, "{in} {out}/sparse.img"),

        Tool("gettype", "识别类型", "识别镜像或文件格式", Category.Utility, "{in}"),
        Tool("getsize", "获取大小", "读取镜像的文件系统大小", Category.Utility, "{in}"),
        Tool("resize2fs", "EXT4 瘦身", "把 ext4 镜像缩小到最小", Category.Utility, "-M {in}"),
        Tool("fspatch", "修补 fs_config", "为解包目录补全 fs_config", Category.Utility, "{in} {out}/fs_config", inputDir = true),
        Tool("unzip", "解压 ZIP", "解压卡刷包", Category.Utility, "-o -d {out} {in}"),
        Tool("zstd", "Zstd 压缩", "压缩或解压 zstd 文件", Category.Utility, "-d {in}"),
    )

    fun byId(id: String) = all.first { it.id == id }
}
