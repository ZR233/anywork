import 'acp.dart';
import 'models.dart' show OperationId, SettingsCommandReply;

abstract interface class AcpPort {
  /// Read comparison prices for exact model values on an identified ACP account.
  Future<List<AcpModelReference>> readAcpModelReferences({
    required String accountId,
    required List<String> modelIds,
  });
  Future<AcpLocalDetectionCommandReply> startAcpLocalDetection({
    required OperationId operationId,
  });
  Future<AcpLocalDetectionCommandReply> cancelAcpLocalDetection({
    required OperationId operationId,
    required OperationId targetOperationId,
  });
  Future<AcpAccountCatalogView> loadAcpAccountCatalog();
  Future<SettingsCommandReply> saveAcpAccount(
    AcpAccountUpdateView account, {
    required OperationId operationId,
    required BigInt? expectedDocumentRevision,
  });
  Future<SettingsCommandReply> removeAcpAccount(
    String accountId, {
    required OperationId operationId,
    required BigInt expectedDocumentRevision,
  });
  Future<AcpAuthCommandReply> startAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required AcpAuthActionView action,
  });
  Future<AcpAuthCommandReply> continueAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required OperationId targetOperationId,
    required String methodId,
  });
  Future<AcpAuthCommandReply> cancelAcpAuth({
    required OperationId operationId,
    required String accountId,
    required OperationId targetOperationId,
  });
  Future<AcpInstallCommandReply> startAcpInstall({
    required OperationId operationId,
    required AcpProviderView provider,
  });
  Future<AcpInstallCommandReply> cancelAcpInstall({
    required OperationId operationId,
    required AcpProviderView provider,
    required OperationId targetOperationId,
  });
  Future<AcpInstallCommandReply> checkAcpInstallUpdate({
    required OperationId operationId,
    required AcpProviderView provider,
  });
}
