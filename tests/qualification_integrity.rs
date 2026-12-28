use deskdive::neuronest::{
    documents::read_authorized_document,
    files::{FileError, compress_to_zip_safe, copy_file_safe, extract_zip_safe, undo_operation},
    storage::LocalStore,
};
use std::{fs, io::Write};
use tempfile::tempdir;

#[test]
fn undo_preserves_replacement_directories() {
    let folder = tempdir().unwrap();
    let root = folder.path();
    let roots = &[root.to_owned()];
    let store = LocalStore::open(&root.join("test.sqlite")).unwrap();
    let source = root.join("source.txt");
    fs::write(&source, "first").unwrap();
    let copy = root.join("copy.txt");
    let archive = root.join("bundle.zip");
    let copy_id = copy_file_safe(&source, &copy, roots, &store).unwrap();
    let (_, _, zip_id) = compress_to_zip_safe(&source, &archive, roots, &store).unwrap();
    let (_, extracted, extract_id) =
        extract_zip_safe(&archive, &root.join("out"), roots, &store).unwrap();
    for (path, id) in [
        (copy, copy_id),
        (archive, zip_id),
        (extracted.join("source.txt"), extract_id),
    ] {
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("new.txt"), "keep").unwrap();
        assert!(matches!(
            undo_operation(&id, roots, &store),
            Err(FileError::UndoConflict(_))
        ));
        assert_eq!(fs::read(path.join("new.txt")).unwrap(), b"keep");
    }
}

#[test]
fn copy_and_archive_preserve_bytes_and_competing_targets() {
    let folder = tempdir().unwrap();
    let root = folder.path();
    let roots = &[root.to_owned()];
    let store = LocalStore::open(&root.join("test.sqlite")).unwrap();
    let src = root.join("data.bin");
    let dst = root.join("copy.bin");
    let bytes = vec![42; 1024 * 1024 + 7];
    fs::write(&src, &bytes).unwrap();
    let id = copy_file_safe(&src, &dst, roots, &store).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), bytes);
    fs::write(&dst, b"changed").unwrap();
    assert!(matches!(
        copy_file_safe(&src, &dst, roots, &store),
        Err(FileError::Collision(_))
    ));
    assert!(undo_operation(&id, roots, &store).is_err());
    assert_eq!(fs::read(dst).unwrap(), b"changed");
    let zip = root.join("bundle.zip");
    compress_to_zip_safe(&src, &zip, roots, &store).unwrap();
    let (_, out, _) = extract_zip_safe(&zip, &root.join("out"), roots, &store).unwrap();
    assert_eq!(fs::read(out.join("data.bin")).unwrap(), bytes);
}

#[test]
fn workbook_preserves_column_identity_and_numeric_sheet_order() {
    let folder = tempdir().unwrap();
    let path = folder.path().join("sample.xlsx");
    let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
    for (index, row) in [
        (10, r#"<c r="B1"><v>10</v></c>"#),
        (
            2,
            r#"<c r="A1" t="inlineStr"><is><t>North</t></is></c><c r="B1"/><c r="D1"><v>42</v></c>"#,
        ),
    ] {
        zip.start_file(
            format!("xl/worksheets/sheet{index}.xml"),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        write!(
            zip,
            "<worksheet><sheetData><row r='1'>{row}</row></sheetData></worksheet>"
        )
        .unwrap();
    }
    drop(zip.finish().unwrap());
    let result = read_authorized_document(&path, &[folder.path().to_owned()], false).unwrap();
    assert_eq!(result.sections[0].verbatim_text, "North |  |  | 42");
    assert_eq!(result.sections[1].verbatim_text, " | 10");
}

#[test]
fn planning_nested_destination_is_read_only() {
    use deskdive::neuronest::files::resolve_scoped_item_path;
    let folder = tempdir().unwrap();
    let root = folder.path();
    let roots = &[root.to_owned()];
    let store = LocalStore::open(&root.join("test.sqlite")).unwrap();
    let src = root.join("input.txt");
    fs::write(&src, "fixture").unwrap();
    let path = resolve_scoped_item_path("nested/deeper/result.txt", None, roots, false).unwrap();
    let absolute = root.join("nested/deeper/result.txt");
    assert_eq!(
        resolve_scoped_item_path(absolute.to_str().unwrap(), None, roots, false).unwrap(),
        path
    );
    assert!(!root.join("nested").exists());
    copy_file_safe(&src, &path, roots, &store).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"fixture");
}

#[test]
fn folder_copy_checks_nested_content_and_refuses_recursive_destinations() {
    use deskdive::neuronest::files::copy_folder_safe;
    let folder = tempdir().unwrap();
    let root = folder.path();
    let roots = &[root.to_owned()];
    let store = LocalStore::open(&root.join("test.sqlite")).unwrap();
    let src = root.join("original");
    fs::create_dir_all(src.join("nested/empty")).unwrap();
    fs::write(src.join("nested/data.csv"), b"42").unwrap();
    assert!(copy_folder_safe(&src, &src.join("inner/copy"), roots, &store).is_err());
    assert!(!src.join("inner").exists());
    let dst = root.join("copy");
    let id = copy_folder_safe(&src, &dst, roots, &store).unwrap();
    assert!(dst.join("nested/empty").is_dir());
    assert_eq!(fs::read(dst.join("nested/data.csv")).unwrap(), b"42");
    fs::write(dst.join("extra"), b"user work").unwrap();
    assert!(matches!(
        undo_operation(&id, roots, &store),
        Err(FileError::UndoConflict(_))
    ));
    assert_eq!(fs::read(dst.join("extra")).unwrap(), b"user work");
}

#[test]
fn folder_move_rejects_recursion_and_detects_added_work_before_undo() {
    use deskdive::neuronest::files::move_or_rename;
    let folder = tempdir().unwrap();
    let root = folder.path();
    let roots = &[root.to_owned()];
    let store = LocalStore::open(&root.join("test.sqlite")).unwrap();
    let src = root.join("original");
    fs::create_dir(&src).unwrap();
    assert!(move_or_rename(&src, &src.join("child/nested"), roots, &store).is_err());
    assert!(!src.join("child").exists());
    let dst = root.join("destination");
    let id = move_or_rename(&src, &dst, roots, &store).unwrap();
    fs::write(dst.join("user.txt"), "new").unwrap();
    assert!(matches!(
        undo_operation(&id, roots, &store),
        Err(FileError::UndoConflict(_))
    ));
    assert_eq!(fs::read(dst.join("user.txt")).unwrap(), b"new");
}
